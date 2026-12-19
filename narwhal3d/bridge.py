"""Geometry bridge: rhino3dm (McNeel's kernel) <-> Blender bmesh.

This is the heart of "same math as the reference CAD application 8". All geometry is authored with
rhino3dm (identical NURBS math to the reference CAD application), then tessellated by sampling into
Blender meshes for the viewport.

Pure-rhino3dm helpers (sample_*) are testable without Blender; *_to_bmesh need bpy.
"""
from __future__ import annotations

import importlib
import importlib.util
import logging
from collections import OrderedDict

import math

import rhino3dm as r3


# ---------------------------------------------------------------------------
# Pure rhino3dm sampling (no bpy needed)
# ---------------------------------------------------------------------------

def sample_curve_xyz(curve, n: int = 64):
    """``(x, y, z)`` display samples at ``T0 + (T1 - T0) * i / n``, the form previews and
    wireframes draw: Rust (`native_nearest.sample`), bit-identical to ``PointAt`` for a
    NurbsCurve, LineCurve, PolylineCurve, PolyCurve or ArcCurve. Any other curve is
    refused by name (NativeNearestError); there is no PointAt route. MEASURED (i7-9700K):
    one ``PointAt`` cost about 9 us, so a 10-point InterpCrv preview's 217 samples took
    1.9 ms per redraw, 0.17 ms through Rust.
    """
    return _native_nearest().sample(curve, n)


def distance_to_curve(curve, point, n: int = 256):
    """The shortest distance from `point` to `curve`, by sampling.

    `point` is a world (x, y, z) tuple. rhino3dm has no `NearestPoint` on
    curves, so we sample densely and take the closest point -- the same
    sampling `sample_curve_offset` relies on. Pure, no bpy. The samples come from
    `sample_curve_xyz` (Rust for a NurbsCurve, the same points).
    """
    return distance_to_samples(sample_curve_xyz(curve, n), point)


def distance_to_samples(samples, point):
    """`distance_to_curve` over samples already taken (``(x, y, z)`` tuples), so a caller
    that keeps a curve's samples gets the same answer without sampling it again."""
    import math

    px, py, pz = point
    best = math.inf
    for p in samples:
        best = min(best, math.dist((px, py, pz), p))
    return best


def sample_curve_offset(curve, distance: float, n: int = 64):
    """Offset a curve by `distance` using its frame normals.

    rhino3dm has no Curve.Offset, so we offset each sampled point along the
    frame's Y axis (left of travel). Good enough for CAD-style Offset MVP.
    """
    d = curve.Domain
    out = []
    for i in range(n + 1):
        t = d.T0 + (d.T1 - d.T0) * i / n
        ok, frame = curve.FrameAt(t)
        if not ok:
            continue
        p = curve.PointAt(t)
        out.append(r3.Point3d(
            p.X + frame.YAxis.X * distance,
            p.Y + frame.YAxis.Y * distance,
            p.Z + frame.YAxis.Z * distance))
    return out


def _uniform_params(dom, n):
    return [dom.T0 + (dom.T1 - dom.T0) * i / n for i in range(n + 1)]


def _grid_points(surface, us, vs):
    """Surface points at the parameter lists `us` x `vs` (rows of Point3d)."""
    return [[surface.PointAt(u, v) for v in vs] for u in us]


# ---------------------------------------------------------------------------
# bmesh assembly (needs bpy / bmesh)
# ---------------------------------------------------------------------------

def _new_bmesh():
    """A fresh display mesh: RECORDED for the runtime, unless `building_bmesh()` asks for
    a real BMesh (the mesh-only Cap / edgefillet input, `_welded_brep_mesh`)."""
    if not _BUILDING_BMESH[0]:
        return DisplayMeshSpec()
    import bmesh
    return bmesh.new()


# ---------------------------------------------------------------------------
# Display meshes RECORDED for the runtime (blocker A5, docs/NATIVE_SCENE_PUBLICATION.md)
#
# Every display producer below builds a `DisplayMeshSpec`: the same calls (`verts.new`,
# `faces.new`, `edges.new`) record positions, polygons and loose edges, and each mesh
# operation (`_recalc_normals`, `_shade_smooth`, `_weld`, ...) records one program step.
# The runtime's `nh_scene_publish_mesh` then builds the mesh natively; the Python BMesh
# display builder is retired. Only `building_bmesh()` -- the mesh-only Cap and
# edgefillet input -- still makes a real BMesh, and none of it is ever published.
# DISPLAY data only -- never document geometry.
# ---------------------------------------------------------------------------

_BUILDING_BMESH = [0]

#: Program steps: the values of host_core.h's NH_SCENE_OP_*.
OP_RECALC_NORMALS, OP_SHADE_SMOOTH, OP_WELD, OP_SPLIT_SHARP = 1, 2, 3, 4
OP_SPLIT_LISTED, OP_DISSOLVE_FLAT, OP_FRAME_UV = 5, 6, 7


class recording_display:
    """Context: display producers record `DisplayMeshSpec`s -- the default; this undoes
    an enclosing `building_bmesh()` for its extent."""

    def __enter__(self):
        self._saved, _BUILDING_BMESH[0] = _BUILDING_BMESH[0], 0
        return self

    def __exit__(self, *exc):
        _BUILDING_BMESH[0] = self._saved
        return False


class building_bmesh:
    """Context: producers build a real BMesh (computational input, never published)."""

    def __enter__(self):
        _BUILDING_BMESH[0] += 1
        return self

    def __exit__(self, *exc):
        _BUILDING_BMESH[0] -= 1
        return False


class _SpecVert:
    __slots__ = ("index", "normal")       # `normal`: written by producers, never stored

    def __init__(self, index):
        self.index = index


class _SpecVerts:
    __slots__ = ("_spec",)

    def __init__(self, spec):
        self._spec = spec

    def new(self, co):
        points = self._spec._points
        points.append((float(co[0]), float(co[1]), float(co[2])))
        return _SpecVert(len(points) - 1)

    def __len__(self):
        return self._spec.vertex_count()

    def ensure_lookup_table(self):
        pass


class _SpecFaces:
    __slots__ = ("_spec",)

    def __init__(self, spec):
        self._spec = spec

    def new(self, verts):
        self._spec._faces.append(tuple(v.index for v in verts))

    def __len__(self):
        return self._spec.face_count()


class _SpecEdges:
    __slots__ = ("_spec",)

    def __init__(self, spec):
        self._spec = spec

    def new(self, verts):
        a, b = verts
        self._spec._loose.append((a.index, b.index))


class DisplayMeshSpec:
    """One display mesh as data: what a producer would have built into a BMesh.

    Polygons are recorded as asked; the runtime skips the ones `faces.new` would refuse
    (too short, a repeated vertex, an existing face), exactly as the producers' own
    ``try/except ValueError`` did. `program` is the producer's mesh operations, in order.
    """

    def __init__(self):
        self._points = []
        self._faces = []
        self._loose = []
        self._arrays = None                # bulk (positions (n, 3), triangles (m, 3))
        self.split_edges = None
        self.program = []
        self.uv_frame = None
        self.params = {}
        self.verts = _SpecVerts(self)
        self.faces = _SpecFaces(self)
        self.edges = _SpecEdges(self)

    def free(self):
        pass

    def normal_update(self):
        pass                               # the runtime derives normals; none are stored

    def step(self, op, **params):
        for key, value in params.items():
            if self.params.setdefault(key, value) != value:
                raise ValueError(f"display mesh step {op}: two different {key} values")
        self.program.append(op)

    def set_triangles(self, verts, tris):
        """Bulk positions and triangles (a tessellation) for an empty spec."""
        import numpy as np

        if self._points or self._faces or self._arrays is not None:
            raise ValueError("bulk triangles go into an empty display mesh")
        pos = np.asarray(verts if not isinstance(verts, zip) else list(verts),
                         dtype=np.float64).reshape(-1, 3)
        tri = np.asarray(tris if not isinstance(tris, zip) else list(tris),
                         dtype=np.uint32).reshape(-1, 3)
        self._arrays = (pos, tri)

    def positions(self):
        import numpy as np

        if self._arrays is not None:
            return self._arrays[0]
        return np.asarray(self._points, dtype=np.float64).reshape(-1, 3)

    def polygons(self):
        """``(offsets, indices)`` of the recorded polygons."""
        return _native_preview().mesh_record_polygons(
            self.vertex_count(),
            None if self._arrays is not None else self._faces,
            bulk_triangles=None if self._arrays is None else self._arrays[1],
        )

    def vertex_count(self):
        return len(self._arrays[0]) if self._arrays is not None else len(self._points)

    def has_faces(self):
        return bool(self._faces) or (self._arrays is not None and len(self._arrays[1]) > 0)

    def face_count(self):
        """How many faces the recorded polygons make (`faces.new` refusals excluded)."""
        return _native_preview().mesh_record_face_count(
            self.vertex_count(),
            None if self._arrays is not None else self._faces,
            bulk_triangles=None if self._arrays is None else self._arrays[1],
        )


class DisplayMeshGroup:
    """A block definition's display mesh: children appended in order, each through its
    optional matrix (``commands._append_bmesh``)."""

    def __init__(self):
        self.children = []

    def add(self, child, matrix=None):
        self.children.append((child, None if matrix is None else _matrix16(matrix)))

    def vertex_count(self):
        return sum(child.vertex_count() for child, _m in self.children)

    def has_faces(self):
        return any(child.has_faces() for child, _m in self.children)

    def free(self):
        pass


def _matrix16(matrix):
    """A 4x4 `mathutils.Matrix` as the runtime's 16 column-major floats."""
    import numpy as np

    return np.array([matrix.col[c][r] for c in range(4) for r in range(4)],
                    dtype=np.float32)


def _is_spec(bm) -> bool:
    return isinstance(bm, (DisplayMeshSpec, DisplayMeshGroup))


def _recalc_normals(bm):
    """``bmesh.ops.recalc_face_normals(faces=all)``, or its recorded step."""
    if isinstance(bm, DisplayMeshSpec):
        bm.step(OP_RECALC_NORMALS)
        return
    import bmesh

    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)


# Chord tolerance in document units for displaying smooth curves. A value of 0.01
# gives roughly 50 segments around a radius-5 circle, scales with object size, and
# remains bounded by ``curve_segments_for``.
CURVE_CHORD_TOL = 0.01
# Display-only mesh metadata; never stored on authoritative document geometry.
CURVE_DISPLAY_TOL_KEY = "narwhal_curve_display_tolerance"

#: - the per-direction ceiling on an ADAPTIVE surface grid. A
#: degenerate (near-zero) tolerance would otherwise drive `curve_segments_for` to
#: its own 1024 maximum in both directions and ask the viewport for ~10^6 quads;
#: 200 keeps even the worst case to 200x200 = 40k, which draws a radius-5 cylinder
#: smoothly many times over. The minimum is 1 (a plane is two triangles).
SURFACE_MAX_SEGMENTS = 200


def _curve_length_estimate(curve, samples: int = 64) -> float:
    """Curve length for sizing the display tessellation, EXACT to tolerance.

    Was a 64-chord sum that under-estimated a curved input (and disagreed with
    `analysis.curve_length`'s 1024-chord version). Now delegates to
    `arclength.length_of` (Gauss-Legendre per knot span). A longer, more accurate
    length means a slightly higher `curve_segments_for` count -- never lower --
    so the display cannot regress to coarser. `samples` is kept for signature
    compatibility; the chord sum survives only as the fallback when the exact
    route raises.
    """
    try:
        from . import arclength
    except ImportError:  # support direct-file loading outside the package
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import arclength
    try:
        return arclength.length_of(curve)
    except Exception:  # noqa: BLE001
        pts = sample_curve_xyz(curve, samples)
        return sum(_dist3(a, b) for a, b in zip(pts[:-1], pts[1:]))


def curve_display_segments(curve, tolerance: float = CURVE_CHORD_TOL) -> int:
    """Adaptive display segment count for a smooth curve: exactly the number of
    segments `_curve_display_points` walks it with (see `_display_params`)."""
    return max(1, len(_display_params(curve, tolerance)) - 1)


def _tess():
    try:
        from . import tessellate
    except ImportError:  # support direct-file loading outside the package
        import tessellate
    return tessellate


#: - the probe for any curve with no knot list (a brep edge's proxy), which may hide
#: many spans; `_edge_display_segments` sizes an edge with it. Derivative evaluation
#: dominates this path on large files, so the probe stays deliberately bounded.
PROBE_NO_KNOTS = 24


def _display_params(curve, tolerance: float):
    """Display sample parameters for ONE smooth (non-polyline, non-PolyCurve) curve.

    Placed in Rust (`native_display`, `display.rs`): the curve is cut into PIECES at its
    genuine C0 corners (full-multiplicity interior knots), so every corner is a sample
    exactly and is never chorded away; each piece is probed uniformly in parameter (4 a
    knot span; 8 for an arc and 24 for another curve with no knot list) and the probe's
    real turn and curvature size it. A one-span piece is walked uniformly; a many-span (or
    degree > 3) piece places its vertices evenly in NEED and bisects any segment whose
    midpoint is off by more than the tolerance. Simple knots are not forced.
    """
    return _display_samples(curve, tolerance)[0]


_curve_display_refusal = None


def last_curve_display_refusal():
    """Why the last curve drew no display vertices, or None."""
    return _curve_display_refusal


def _display_samples(curve, tolerance: float):
    """(params, points) of `_display_params`, from Rust (`native_display`) for every curve
    class: NurbsCurve, ArcCurve, LineCurve, PolylineCurve and PolyCurve.

    A curve Rust cannot read (another class, a 2-D record, a curve openNURBS cannot
    evaluate) draws NOTHING: ``([], [])``, its reason logged (logger narwhal3d.display)
    and kept in `last_curve_display_refusal()`. Display only: the vertices are never the
    geometry, and no other route guesses at them."""
    global _curve_display_refusal
    try:
        from . import native_display
    except ImportError:          # loaded standalone (tests / probes)
        import native_display
    try:
        return native_display.display_samples(curve, tolerance)
    except native_display.DisplaySamplesRefused as exc:
        _curve_display_refusal = str(exc)
        logging.getLogger("narwhal3d.display").warning("%s", exc)
        return [], []


def display_tolerance(curve, tolerance: float = CURVE_CHORD_TOL) -> float:
    """The DEFAULT display chord tolerance for `curve`: `tolerance`, relaxed for a
    large curve to `tessellate.CURVE_REL_CHORD` of its bounding-box diagonal (-
    0.5 px when the curve fills a 2000 px view; see that constant)."""
    try:
        bb = curve.GetBoundingBox()
        size = _dist3(_xyz(bb.Min), _xyz(bb.Max))
    except Exception:  # noqa: BLE001
        return tolerance
    return _tess().relative_tolerance(size, tolerance)


#: The segment tessellations of the PolyCurves edited in place lately (a grip drag):
#: ``{object name: {segment fingerprint: (tolerance, points)}}``, the most recent
#: `SEG_TESS_OBJECTS` objects. A grip belongs to only one or two segments, so caching
#: avoids re-tessellating every segment of a joined curve on each mouse move.
_SEG_TESS = {}
SEG_TESS_OBJECTS = 8
#: - a cached segment is reused when its tolerance is within this ratio of the one
#: asked for: `display_tolerance` follows the curve's size, which a drag changes a
#: little on every move, and a 25 % finer/coarser chord cannot be seen (it is a
#: fraction of a pixel by construction -- `tessellate.CURVE_REL_CHORD`). Display only.
SEG_TESS_TOL_RATIO = 1.25


def _seg_cache_for(name):
    """The (most-recently-used) segment cache of display object `name`."""
    c = _SEG_TESS.pop(name, None)
    if c is None:
        c = {}
    _SEG_TESS[name] = c
    while len(_SEG_TESS) > SEG_TESS_OBJECTS:
        _SEG_TESS.pop(next(iter(_SEG_TESS)))
    return c


def _curve_display_points(curve, tolerance: float, seg_cache=None):
    """3-D points for displaying `curve`, with every CORNER preserved.

    Three cases, in order:

    * a polyline (all straight runs) -> its EXACT vertices, so corners are never
      rounded off;
    * a PolyCurve (what `Join` produces from mixed straight + curved pieces) ->
      each segment is tessellated on its own and the pieces are concatenated, so
      the interior joints stay sharp. Uniform sampling across the whole curve
      would MISS those joints and "lose the shape" (a line+arc+line
      join dropped its two line/arc corners);
    * any other curve (circle, arc, ellipse, free NURBS) -> adaptive sampling sized
      by each piece's real turn and curvature (`_display_params`) that ALSO puts a
      vertex onto every FULL-MULTIPLICITY interior knot. A
      circle/arc is a single NurbsCurve with interior knots of multiplicity ==
      degree; moving a control point there makes a real C0 corner (49.64
      deg on a circle). The plain uniform walk lands on such a knot only for special
      counts, so it tessellated the corner away at ~75% of radii. Only
      full-multiplicity knots are forced, not every knot, so a smooth many-knot
      curve keeps its adaptive count.
    """
    verts3d = _polyline_vertices(curve)
    if verts3d is not None and len(verts3d) >= 2:
        return verts3d
    segments = _explode_to_segments(curve)
    if segments is not None and len(segments) > 1:
        seg_rows = []
        fresh = {} if seg_cache is not None else None
        for seg in segments:
            seg_pts = fp = None
            if seg_cache is not None:
                # `seg_cache` (`_seg_cache_for`): a segment whose serialisation is
                # unchanged keeps its points; only the edited ones are re-tessellated
                fp = curve_fingerprint(seg)
                hit = seg_cache.get(fp) if fp is not None else None
                if (hit is not None and tolerance > 0.0
                        and 1.0 / SEG_TESS_TOL_RATIO <= hit[0] / tolerance
                        <= SEG_TESS_TOL_RATIO):
                    seg_pts = hit[1]
                    fresh[fp] = hit
            if seg_pts is None:
                seg_pts = _curve_display_points(seg, tolerance)
                if fresh is not None and fp is not None:
                    fresh[fp] = (tolerance, seg_pts)
            seg_rows.append(seg_pts)
        if seg_cache is not None:
            seg_cache.clear()                # only the segments the curve has NOW
            seg_cache.update(fresh)
        try:
            from . import native_display
        except ImportError:          # loaded standalone (tests / probes)
            import native_display
        pts = native_display.stitch_polycurve_display_points(seg_rows)
        if len(pts) >= 2:
            return pts
    return _display_samples(curve, tolerance)[1]


def _interior_knot_params(curve):
    """Interior knot parameters that are a genuine C0 CORNER: distinct knots STRICTLY
    inside a NurbsCurve's domain whose MULTIPLICITY reaches the curve's degree.

    A NURBS curve is only C0 -- a tangent discontinuity, a real corner -- where an
    interior knot has multiplicity == degree ("full multiplicity"). A circle/arc is
    one NurbsCurve with such knots at its quadrant junctions; moving the control point
    there makes a visible kink (moving a circle's on-axis CV lands a sample
    on the knot to 1.66e-9 and a 12.6 deg corner). Forcing a display vertex onto each
    full-multiplicity knot is what keeps that corner from being chorded away.

    MULTIPLICITY IS THE DISCRIMINATOR (correcting 's superset): a SIMPLE
    interior knot (multiplicity < degree) is still C1+, i.e. SMOOTH, so it is NOT
    forced -- a smooth free-form NURBS with many simple knots keeps its adaptive count
    instead of gaining a vertex per knot, and a smooth circle's full-mult quadrant
    knots are forced but, lying on a smooth curve, add no spurious corner. Non-
    NurbsCurve inputs (a line, an arc-curve) expose no knot list and return [].
    """
    knots = getattr(curve, "Knots", None)
    if knots is None:
        return []
    try:
        vals = list(knots.ToList())
        degree = int(curve.Degree)
        d = curve.Domain
        lo, hi = d.T0, d.T1
    except Exception:  # noqa: BLE001
        return []
    if hi <= lo or degree < 1:
        return []
    eps = (hi - lo) * 1e-9
    interior = sorted(v for v in vals if lo + eps < v < hi - eps)
    # Group equal knots to count multiplicity, but keep the EXACT knot value (not a
    # rounded one) so the forced sample lands on the knot to machine precision.
    groups = []  # [value, count]
    for v in interior:
        if groups and abs(v - groups[-1][0]) <= eps:
            groups[-1][1] += 1
        else:
            groups.append([v, 1])
    return [val for val, m in groups if m >= degree]


def _explode_to_segments(curve):
    """A PolyCurve's segment curves, else None.

    A join of mixed pieces is a `PolyCurve`; its `Explode` returns the segment
    curves (- the same call `explode_curve` uses). Only PolyCurves are
    exploded here. A plain NurbsCurve's interior C0 corners (a control point moved
    at a multiplicity>=degree knot) are NOT joints between segments -- they are
    handled by forcing a sample onto every interior knot (`_interior_knot_params`),
    not by exploding.
    """
    if not isinstance(curve, r3.PolyCurve):
        return None
    try:
        segs = curve.Explode()
    except Exception:  # noqa: BLE001
        return None
    return list(segs) if segs else None


def curve_curve_intersections(a, b, tol: float = 1e-6):
    """Thin wrapper over `intersect.curve_curve`.

    rhino3dm has no general curve/curve intersection -- only analytic primitives.
    The recursive-subdivision algorithm is pure (rhino3dm only, no bpy) and lives
    in ``intersect.py`` so it remains independent of Blender; this hands it the two
    rhino3dm curves. Returns a list of ``intersect.CurveX`` values, empty when
    disjoint and with an ``overlap`` entry for coincident curves. Raises
    ``ValueError`` when ``a is b``.
    """
    try:
        from . import intersect
    except ImportError:  # support direct-file loading outside the package
        import intersect
    return intersect.curve_curve(a, b, tol)


def curve_offset(curve, distance, normal=(0.0, 0.0, 1.0), corner="Sharp",
                 tolerance=1e-3, *, loose=False, trim=True, cap="None"):
    """Thin wrapper over `offset.curve_offset`.

    rhino3dm has no `Curve.Offset`. The pure module offsets a planar curve in the
    plane with the given `normal`: exact for lines/circles/arcs/polylines, a
    fitted approximation (with reported deviation) for general NURBS. Returns an
    `offset.OffsetResult`. Command wiring (Distance/Corner/BothSides/... options,
    quoted in `offset.py`) is the command layer's, in commands.py.
    """
    try:
        from . import offset as _offset
    except ImportError:  # support direct-file loading outside the package
        import offset as _offset
    return _offset.curve_offset(curve, distance, normal, corner, tolerance,
                                loose=loose, trim=trim, cap=cap)


def cap_offset_curves(first_curve, second_curve, cap="Flat"):
    """Close two open offset curves into one closed exact ``PolyCurve``."""
    try:
        from . import offset as _offset
    except ImportError:  # support direct-file loading outside the package
        import offset as _offset
    return _offset.cap_offset_pair(first_curve, second_curve, cap=cap)


def offset_curve(curve, distance, plane_normal=None, corner="Sharp", tolerance=1e-3,
                 *, loose=False, trim=True, cap="None"):
    """THE curve offset for the Offset command -- exact wherever an exact offset
    exists. Returns an `offset.OffsetResult` (`.curve`, `.exact`, `.max_deviation`,
    `.warning`). Raises ValueError, naming the reason, when there is no offset (an inward
    offset past a radius, or an unbuilt corner style).

    Compared at distance 1 with the previous sampled-and-fitted route
    (`sample_curve_offset` plus a fit through 65 points):

        input            old route max dev   this
        line             2e-16               0 (exact)
        L polyline       0.645               0 (exact; Sharp corner)
        closed rectangle 1.0                 2e-15 (exact)
        arc r5           4.5e-4              3e-15 (exact: a concentric rational arc)
        S-curve          0.948               4.6e-4 (approx, within tolerance)

    The old route's offset direction was `FrameAt.YAxis`. That is undefined at a polyline
    corner, and on a free-form curve it follows the CURVATURE, so it FLIPPED SIDE at an
    inflection (the S-curve went right, then left).

    * exact for lines, arcs, circles and polylines (`offset.curve_offset`); APPROXIMATE only
      for a free-form curve (`offset._offset_free_form_approx`, which says why). Then
      `.exact` is False and `.warning` starts with "approx";
    * the offset lies in the curve's own plane: `plane_normal` defaults to that plane's
      normal, turned to face world +Z (a curve in a vertical plane: +Y, then +X), and to
      world Z for a non-planar curve. the reference CAD application's InCPlane passes the CPlane normal;
    * SIDE, (the reference CAD application picks it with the mouse): a positive distance is to the LEFT of
      travel seen from +normal. For a CLOSED planar curve it is OUTWARD whichever way the
      curve runs, as the old command treated a circle.
    """
    # rhino3dm has no `TryGetPlane`; `analysis.curve_plane` is Newell's normal of
    # points ON the curve -- exact for a planar curve, and its sign is the curve's winding.
    winding = _analysis().curve_plane(curve)
    if plane_normal is not None:
        n = [float(c) for c in plane_normal]
    elif winding is not None:
        n = list(winding[1])
        for k in (2, 1, 0):
            if abs(n[k]) > 1e-12:
                if n[k] < 0:
                    n = [-c for c in n]
                break
    else:
        n = [0.0, 0.0, 1.0]               # a straight line, or a non-planar curve
    d = float(distance)
    if bool(curve.IsClosed) and winding is not None \
            and sum(a * b for a, b in zip(winding[1], n)) > 0.0:
        d = -d                            # counter-clockwise about n: left is INSIDE
    res = curve_offset(curve, d, tuple(n), corner, tolerance,
                       loose=loose, trim=trim, cap=cap)
    if res.curve is None:
        raise ValueError(res.warning or "the offset is degenerate")
    if not res.exact:
        if loose:
            res.warning = (f"loose: edit-point offset (degree and knots preserved; "
                           f"measured max deviation {res.max_deviation:.2e})")
        else:
            res.warning = ("approx: a free-form curve has no exact offset curve; fitted to "
                           f"max deviation {res.max_deviation:.2e}"
                           + (f" ({res.warning})" if res.warning else ""))
    return res


def split_curve(curve, cutters, tol: float = 1e-6):
    """Thin wrapper over `intersect.split_curve_by` (the reference CAD application's Split).

    Splits `curve` where the `cutters` cross it; returns pieces in order (a
    single-element list holding the original when nothing cuts). Closed curves
    are reopened/rejoined at the seam so N cuts give N pieces. Command wiring is
    the command layer's, in commands.py.
    """
    return _intersect().split_curve_by(curve, cutters, tol)


def trim_curve(curve, cutters, keep_point, tol: float = 1e-6, pieces=None):
    """the reference CAD application's Trim of one curve: see :func:`trim_split_pieces`.

    Discards the piece nearest `keep_point` (the clicked "trim away" part) and returns what
    remains. `pieces` is the split already computed by :func:`split_curve` for the same
    arguments, if the caller has it.
    """
    if pieces is None:
        pieces = split_curve(curve, cutters, tol)
    return trim_split_pieces(curve, pieces, keep_point)[0]


def trim_split_pieces(curve, pieces, keep_point):
    """``(kept, removed)``: remove the piece of `pieces` under `keep_point`, and ONLY it.

    `pieces` is ``split_curve(curve, ...)``. Trim cuts at the two crossings that bracket the
    pick; every other crossing is left uncut, so what remains is ONE curve on each side of
    the removed piece (open curve: up to two; closed curve: one, running across the seam).
    DERIVED (commands/trim.htm "Select the parts ... to trim away", one pick per part, and
    report #128): keeping every split piece as its own object left the other parts
    bounded by crossings only at their ENDS, so picking them next answered "the cutting
    objects do not cross" and the user had to delete them by hand.

    The remainder is cut from `curve` itself with `Curve.Trim`, which keeps the exact NURBS
    (no approximation). Python, not Rust: it only orchestrates rhino3dm curve objects.
    The removed piece is chosen as before, by `intersect.trim_curve_by` (nearest piece).
    """
    pieces = list(pieces)
    if len(pieces) <= 1:
        return pieces, []
    survivors = _intersect().trim_curve_by(curve, [], keep_point, pieces=pieces)
    drop = next(i for i, p in enumerate(pieces) if not any(p is s for s in survivors))
    removed = pieces[drop]

    dom = curve.Domain
    t0, t1 = dom.T0, dom.T1
    eps = (t1 - t0) * 1e-9
    box = curve.GetBoundingBox()
    near = 1e-9 * max(1.0, box.Min.DistanceTo(box.Max))

    drift = (t1 - t0) * 1e-6

    def own_param(t, end):
        """`curve`'s own parameter of the piece end `end`, whose piece domain says `t`.

        MEASURED (report #146): splitting an open PolyCurve (an earlier trim's seam join)
        at a parameter 8.8e-8 past a segment joint snaps the cut onto the joint and
        reparameterises the tail, so the pieces' domains drift up to ~1e-7 from where
        their ends really lie: `curve.PointAt(t)` missed the piece end by 5.3e-7 and
        every later trim of that curve failed. The end itself IS on `curve`, so its
        exact closest parameter is used, provided it stays next to `t`.
        """
        if curve.PointAt(t).DistanceTo(end) <= near:
            return t
        q = _intersect()._closest_param(curve, (end.X, end.Y, end.Z))
        if abs(q - t) <= drift and curve.PointAt(q).DistanceTo(end) <= near:
            return q
        return None

    def own_span(piece):
        """The piece's interval on `curve`'s own parameters, or None (the rejoined seam piece)."""
        a, b = piece.Domain.T0, piece.Domain.T1
        if not (t0 - eps <= a < b <= t1 + eps):
            return None
        a, b = own_param(a, piece.PointAtStart), own_param(b, piece.PointAtEnd)
        if a is None or b is None:
            return None
        return (max(a, t0), min(b, t1))

    spans = [own_span(p) for p in pieces]
    sub = curve.Trim
    if not bool(curve.IsClosed):
        if any(s is None for s in spans):
            raise ValueError("Trim: a split piece is not on the curve's own parameters")
        lo, hi = spans[drop]
        kept = [sub(a, b) for a, b in ((t0, lo), (hi, t1)) if b - a > eps]
        return kept, [removed]
    known = [s for s in spans if s is not None]
    if not known:
        raise ValueError("Trim: no split piece is on the curve's own parameters")
    if spans[drop] is None:
        # the removed piece runs across the seam: the rest is one span inside the domain
        return [sub(min(a for a, _ in known), max(b for _, b in known))], [removed]
    lo, hi = spans[drop]
    parts = [sub(a, b) for a, b in ((hi, t1), (t0, lo)) if b - a > eps]
    if len(parts) == 1:
        return parts, [removed]
    joined = r3.PolyCurve()               # across the seam, as split_curve rejoins it
    for part in parts:
        joined.Append(part)
    return [joined], [removed]


def _native_nearest():
    try:
        from . import native_nearest
    except ImportError:  # support direct-file loading outside the package
        import native_nearest
    return native_nearest


def _native_preview():
    try:
        from . import native_preview
    except ImportError:  # support direct-file loading outside the package
        import native_preview
    return native_preview


def _intersect():
    try:
        from . import intersect
    except ImportError:  # support direct-file loading outside the package
        import intersect
    return intersect


def _trim():
    try:
        from . import trim
    except ImportError:  # support direct-file loading outside the package
        import trim
    return trim


def trim_surface(surface, keep_point, field, nu: int = 64, nv: int = 64):
    """Trim `surface` along the signed `field`'s zero set, keeping the side
    containing `keep_point`. Returns a `trim.TrimResult`.

    `field` is ``f(point) -> signed scalar`` whose zero set is the cutter; build it
    with `trim.plane_field`/`cylinder_field`/`sphere_field` for a primitive cutter
    (re-exported as `bridge.trim.*`). This is a MESH trim, an APPROXIMATION at
    tessellation density -- rhino3dm has no Brep/Surface Split, so an exact NURBS
    trimmed face is impossible through this API. When
    the cutter misses the surface the whole surface comes back with `missed=True`,
    never an empty mesh. Command wiring is the command layer's; draw it with
    `trim_result_to_bmesh`.
    """
    return _trim().trim_surface_mesh(surface, keep_point, field, nu, nv)


def trim_result_to_bmesh(result):
    """Turn a `trim.TrimResult`'s vertices/faces into a bmesh for display."""
    bm = _new_bmesh()
    bverts = [bm.verts.new(v) for v in result.vertices]
    for tri in result.faces:
        try:
            bm.faces.new([bverts[i] for i in tri])
        except ValueError:
            # a duplicate face (shared cell edge) is harmless -- skip it
            pass
    return bm


def fillet_curves(curve_a, curve_b, radius, trim: bool = True, extend_other: str = "Line",
                  extend_arcs_by: str = "Arc"):
    """Thin wrapper over `fillet.fillet_curves` (the reference CAD application's Fillet).

    Builds the arc of `radius` tangent to both curves in their corner: closed-form for
    lines and arcs, Newton on the exact distance for free-form curves (with optional G2
    smooth extension when `extend_other="Smooth"`). Raises ValueError for parallel lines,
    concentric circles, or a radius that does not fit. Returns a `fillet.CornerResult`
    (arc + the inputs trimmed to the tangent points when `trim`).

    this used to call the LINE-only `fillet_lines`, so the general kernel built was unreachable from here -- a line + circle fillet was refused.
    """
    return _fillet().fillet_curves(curve_a, curve_b, radius, trim, extend_other=extend_other,
                                   extend_arcs_by=extend_arcs_by)


def chamfer_curves(curve_a, curve_b, dist_a, dist_b, trim: bool = True, extend_other: str = "Line",
                   extend_arcs_by: str = "Arc"):
    """Thin wrapper over `fillet.chamfer_curves` (the reference CAD application's Chamfer): exact for
    two lines, an arc-length walk-back for any other curve (with optional G2 smooth extension)."""
    return _fillet().chamfer_curves(curve_a, curve_b, dist_a, dist_b, trim, extend_other=extend_other,
                                    extend_arcs_by=extend_arcs_by)


def _fillet():
    try:
        from . import fillet
    except ImportError:  # support direct-file loading outside the package
        import fillet
    return fillet


def curve_display_bmesh(curve, tolerance=None, seg_cache=None):
    """A curve as an edge-chain bmesh for the VIEWPORT, sized to a chord tolerance.

    `tolerance=None` (the document display, e.g. after Open) means
    `display_tolerance(curve)`: CURVE_CHORD_TOL, relaxed for a large curve so it is
    never drawn finer than ~0.5 px when it fills the view. An explicit tolerance (the
    zoom path, ) is honoured exactly.

    Smooth curves (circle, arc, ellipse, free NURBS) get an adaptive segment
    count from their length and the chord tolerance, so a big circle is smooth
    and a small one is not over-tessellated. Polylines are drawn through
    their exact vertices, and a joined PolyCurve is tessellated segment by
    segment, so no corner is ever rounded off (see `_curve_display_points`).
    """
    verts3d = None
    if tolerance is None:
        if _PREFETCH_DISPLAY:
            # computed by an Open's worker for a curve with this exact serialisation
            verts3d = _take_prefetched(_PREFETCH_DISPLAY, curve_fingerprint(curve))
        tolerance = display_tolerance(curve) if verts3d is None else None
    if verts3d is None:
        verts3d = _curve_display_points(curve, tolerance, seg_cache)
    bm = _new_bmesh()
    vs = [bm.verts.new(p) for p in verts3d]
    for a, b in zip(vs[:-1], vs[1:]):
        bm.edges.new((a, b))
    return bm


def surface_to_bmesh(surface, nu=None, nv=None):
    """Grid-sample any surface (NurbsSurface / RevSurface / face) to a mesh.

    With `nu`/`nv` left None (the DISPLAY default) the grid is ADAPTIVE and
    KNOT-AWARE: each direction's sample count comes from the chord
    tolerance (`_surface_axis_params`, in Rust; a plane collapses to the minimum, a cylinder
    gets ~50 facets around but 1 up its straight height) and the sample lines fall
    on the surface's own knots. Passing explicit `nu`/`nv` forces a uniform grid,
    for callers that need a fixed one.
    """
    bm = _new_bmesh()
    if nu is None or nv is None:
        us = _surface_axis_params(surface, 0, CURVE_CHORD_TOL)
        vs = _surface_axis_params(surface, 1, CURVE_CHORD_TOL)
        if us is None or vs is None:
            return bm      # refused by name (`last_surface_display_refusal`): no grid
    else:
        us = _uniform_params(surface.Domain(0), nu)
        vs = _uniform_params(surface.Domain(1), nv)
    _build_grid(bm, surface, us, vs)
    _recalc_normals(bm)
    _shade_smooth(bm)
    return bm


def _dist3(a, b) -> float:
    return math.sqrt((a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2 + (a[2] - b[2]) ** 2)


def _surface_closed(surface, direction: int) -> bool:
    """True if the surface wraps on itself in `direction` (0=u, 1=v)."""
    try:
        return bool(surface.IsClosed(direction))
    except Exception:  # noqa: BLE001
        return False


def _build_grid(bm, surface, us, vs):
    """Add a grid of verts + quads for a surface patch over the parameter lists
    `us` x `vs`, WELDING closed seams.

    `us`/`vs` are the sample parameters in each direction (uniform for the boolean
    path, adaptive + knot-aware for display -- ). For backward compatibility
    an INT may be passed in either slot and is expanded to that many uniform
    samples. A cylinder wall is closed in u: its first and last columns of grid
    points sit at the same place. If they are separate vertices the smooth-shaded
    normals do not average across the seam, producing a visible shading line. Reusing
    the first column or row in a closed direction removes that seam.
    Positions are unchanged, so nothing that reads the mesh geometry is affected.

    PointAt / NormalAt come from Rust (`native_nearest.surface_grid`), the only route. A
    surface it refuses gets NO grid; the reason is logged and kept in
    `last_surface_display_refusal()`.
    """
    if isinstance(us, int):
        us = _uniform_params(surface.Domain(0), us)
    if isinstance(vs, int):
        vs = _uniform_params(surface.Domain(1), vs)
    global _surface_display_refusal
    native = _native_nearest()
    try:
        grid_pts, grid_nrm = native.surface_grid(surface, us, vs)
    except native.SurfaceGridRefused as exc:
        # Refused by name: NO grid for this surface (display only; nothing approximates it).
        _surface_display_refusal = str(exc)
        logging.getLogger("narwhal3d.display").warning("%s", exc)
        return
    nu, nv = len(us) - 1, len(vs) - 1
    closed_u = _surface_closed(surface, 0)
    closed_v = _surface_closed(surface, 1)
    vgrid = []
    for i in range(nu + 1):
        row = []
        for j in range(nv + 1):
            if closed_u and i == nu:
                v = vgrid[0][j]            # seam in u: reuse the first column
            elif closed_v and j == nv:
                v = row[0]                 # seam in v: reuse the first row
            else:
                v = bm.verts.new(grid_pts[i][j])
                v.normal = grid_nrm[i][j]
            row.append(v)
        vgrid.append(row)
    for i in range(nu):
        for j in range(nv):
            try:
                bm.faces.new([vgrid[i][j], vgrid[i + 1][j],
                              vgrid[i + 1][j + 1], vgrid[i][j + 1]])
            except ValueError:
                pass


_surface_display_refusal = None


def last_surface_display_refusal():
    """Why the last surface (or face) drew no display grid, or None."""
    return _surface_display_refusal


def _surface_axis_params(surface, direction, tolerance):
    """Adaptive, KNOT-AWARE display grid lines along a surface direction, placed in Rust
    (`native_nearest.surface_display_params`): a count from the chord tolerance, a line on
    every interior knot, and lines placed by the iso-curves' turn where they bend.

    Returns None for a surface Rust refuses; the caller then draws NO grid for it and the
    reason is logged and kept in `last_surface_display_refusal()`. Display only: the grid is
    never the geometry, and no other route guesses at it."""
    global _surface_display_refusal
    native = _native_nearest()
    try:
        return native.surface_display_params(surface, direction, tolerance)
    except native.SurfaceDisplayRefused as exc:
        _surface_display_refusal = str(exc)
        logging.getLogger("narwhal3d.display").warning("%s", exc)
        return None


#:  the most two neighbouring display facets of ONE smooth surface may
#: turn. (Blender's `extract_edge_factor_mesh` / `edge_factor_calc`): Shaded's
#: edge overlay, at `wireframe_threshold = 0`, draws every mesh edge whose two faces meet
#: at more than acos(0.995) = 5.73 deg -- so a coarser grid shows its facet joints as
#: lines. Surface placement starts from the curves' own 5 deg max-angle rule and verifies
#: to 5.5 deg (below Blender's 5.73 deg, but above a 72-facet circle's 5.27).
SURFACE_EDGE_SHOWN_DEG = 5.73


def _edge_display_segments(edge, tolerance: float, probe: int = PROBE_NO_KNOTS) -> int:
    """Adaptive segment count for one 3-D edge, from its real TURN and curvature
    (`tessellate.piece_segments_for`), not "a full circle of the same length" -- that
    model gave every curved edge >= 72 segments, while trimmed-cap ear clipping grows
    super-linearly with the segment count."""
    d = edge.Domain
    pts, tans = [], []
    for k in range(probe + 1):
        t = d.T0 + (d.T1 - d.T0) * k / probe
        p, v = edge.PointAt(t), edge.TangentAt(t)
        pts.append((p.X, p.Y, p.Z))
        tans.append((v.X, v.Y, v.Z))
    return _tess().piece_segments_for(pts, tans, tolerance)


# Below this dihedral angle neighbouring facets of ONE surface are shaded smooth.
# Kept for reference/measurement; our display meshes are unwelded per brep face,
# so hard creases BETWEEN faces already come for free (separate vertex islands).
SMOOTH_ANGLE_DEG = 40.0


def _shade_smooth(bm):
    """Smooth-shade the display mesh: the reason a curved surface looks round.

    Every face is marked smooth, so Blender shades it from normals averaged
    across neighbouring facets of the SAME connected surface. A cylinder wall is
    one connected grid, so it reads as round instead of a faceted prism.

    Hard edges need no special handling here: brep_to_bmesh builds each brep face
    as its OWN vertex island (faces are not welded together), so the crease
    between a box's sides, or between a cylinder wall and its flat cap, is already
    a discontinuity in the mesh -- smooth shading cannot bleed across it. A flat
    face (a box side, a triangulated cap) is coplanar, so smoothing it still
    reads flat. Shading flags only; no vertex moves, so booleans are unaffected.
    """
    if isinstance(bm, DisplayMeshSpec):
        bm.step(OP_SHADE_SMOOTH)
        return
    for f in bm.faces:
        f.smooth = True


def _weld_shading(bm, sharp_deg: float = 40.0):
    """Make a MESH-display mesh shade smoothly WITHOUT losing its hard edges. `brep_to_bmesh` builds each brep face as its own vertex island -- correct
    for a primitive (one connected grid per analytic face) but fatal for a boolean
    result, which is thousands of LONE faces: no two share a vertex, so smooth shading
    can average nothing and a unioned cylinder reads faceted even though every face's
    smooth flag is set (2616 faces / 10464 verts = 4.0 per face, unwelded).

    Fix: WELD every coincident vertex so a smooth region becomes one connected island
    whose normals average, then SPLIT back only the edges whose two faces meet at more
    than `sharp_deg` -- a box corner, a cylinder wall meeting its flat cap -- so those
    creases stay a mesh discontinuity and keep their hard shading. `sharp_deg` is (40 deg): comfortably above the few-degree angle between adjacent facets of one
    smooth surface, comfortably below a 90 deg structural edge.

    Shading/topology only -- no vertex MOVES, so the geometry (bbox, volume) is
    unchanged; this touches the DISPLAY mesh, never the brep.
    """
    _recalc_normals(bm)
    _weld(bm)
    bm.step(OP_SPLIT_SHARP, sharp_angle=math.radians(sharp_deg))
    _recalc_normals(bm)
    _shade_smooth(bm)


def _loop_points_3d(brep, loop, tolerance: float = CURVE_CHORD_TOL, tol: float = 1e-7):
    """Ordered 3-D boundary points of a brep face loop, from its edge curves.

    Samples each non-singular 3-D edge at the host boundary, then delegates
    oriented concatenation, strict-tolerance join deduplication, and closure
    stripping to `native_preview.stitch_trim_loop_3d`.
    """
    try:
        from . import native_preview
    except ImportError:  # support direct-file loading outside the package
        import native_preview

    edges = []
    for ti in range(len(loop.Trims)):
        trim = loop.Trims[ti]
        ei = trim.EdgeIndex
        if ei < 0:                      # singular/seam trim: no 3-D edge
            continue
        edge = brep.Edges[ei]
        try:
            linear = edge.IsLinear()
        except Exception:  # noqa: BLE001
            linear = False
        steps = 1 if linear else _edge_display_segments(edge, tolerance)
        d = edge.Domain
        samples = [
            (p.X, p.Y, p.Z)
            for k in range(steps + 1)
            for p in (edge.PointAt(d.T0 + (d.T1 - d.T0) * k / steps),)
        ]
        edges.append((samples, bool(getattr(trim, "IsReversed", False))))
    return native_preview.stitch_trim_loop_3d(edges, tol=tol)


def _add_trimmed_planar_face(bm, brep, face) -> bool:
    """Triangulate one PLANAR face inside its trim loop. True iff it did.

    Returns False -- so the caller keeps the grid -- when the face has inner
    loops (a hole; not supported, see tessellate.py), when the boundary is
    degenerate, or when ear clipping cannot resolve the polygon. An unsupported
    face is thus never silently drawn wrong (the explicit-refusal policy).
    """
    try:
        from . import tessellate
    except ImportError:  # support direct-file loading outside the package
        import tessellate

    if len(face.Loops) != 1:            # holes not supported -> keep the grid
        return False
    pts3d = _loop_points_3d(brep, face.OuterLoop)
    if len(pts3d) < 3:
        return False
    du, dv = face.Domain(0), face.Domain(1)
    um, vm = (du.T0 + du.T1) / 2.0, (dv.T0 + dv.T1) / 2.0
    nrm = face.NormalAt(um, vm)
    u_axis, v_axis = tessellate.plane_basis((nrm.X, nrm.Y, nrm.Z))
    origin = pts3d[0]
    poly2d = tessellate.project_to_plane(pts3d, origin, u_axis, v_axis)
    tris = tessellate.ear_clip(poly2d)
    if len(tris) != len(pts3d) - 2:     # stalled / non-simple -> grid fallback
        return False
    verts = [bm.verts.new(p) for p in pts3d]
    for (i, j, k) in tris:
        try:
            bm.faces.new((verts[i], verts[j], verts[k]))
        except ValueError:              # a duplicate/degenerate tri
            pass
    return True


# Display-only cache for native imported Extrusions. The key contains no document
# object or OCCT master: it is a value fingerprint, so entries are safe to share across
# documents. Values are canonical mesh arrays only; every hit gets a fresh BMesh.
_EXTRUSION_DISPLAY_CACHE = OrderedDict()
_EXTRUSION_DISPLAY_CACHE_BYTES = 0
_EXTRUSION_DISPLAY_CACHE_MAX_BYTES = 64 * 1024 * 1024
_EXTRUSION_DISPLAY_CACHE_MAX_ENTRIES = 32
_EXTRUSION_DISPLAY_CACHE_HITS = 0
_EXTRUSION_DISPLAY_CACHE_MISSES = 0


def clear_extrusion_display_cache():
    """Clear viewport-only native-extrusion mesh reuse state and counters."""
    global _EXTRUSION_DISPLAY_CACHE_BYTES, _EXTRUSION_DISPLAY_CACHE_HITS
    global _EXTRUSION_DISPLAY_CACHE_MISSES
    _EXTRUSION_DISPLAY_CACHE.clear()
    _EXTRUSION_DISPLAY_CACHE_BYTES = 0
    _EXTRUSION_DISPLAY_CACHE_HITS = 0
    _EXTRUSION_DISPLAY_CACHE_MISSES = 0


def extrusion_display_cache_stats():
    """Return counters for the viewport cache (not document geometry)."""
    return {"entries": len(_EXTRUSION_DISPLAY_CACHE),
            "bytes": _EXTRUSION_DISPLAY_CACHE_BYTES,
            "hits": _EXTRUSION_DISPLAY_CACHE_HITS,
            "misses": _EXTRUSION_DISPLAY_CACHE_MISSES}


def _native_preview():
    try:
        from . import native_preview
    except ImportError:  # loaded standalone by actual-host probes
        import native_preview
    return native_preview


def _extrusion_display_descriptor(extrusion):
    """Return ``(key, frame)`` or ``None`` when rigid reuse is not provable."""
    try:
        profile_count = int(extrusion.ProfileCount)
        if profile_count <= 0:
            return None
        path_start = (float(extrusion.PathStart.X), float(extrusion.PathStart.Y),
                      float(extrusion.PathStart.Z))
        path_end = (float(extrusion.PathEnd.X), float(extrusion.PathEnd.Y),
                    float(extrusion.PathEnd.Z))
        path_tangent = (float(extrusion.PathTangent.X), float(extrusion.PathTangent.Y),
                        float(extrusion.PathTangent.Z))
        cap_count = int(extrusion.CapCount)
        ext_flags = (
            (1 if extrusion.IsCappedAtBottom else 0)
            | (2 if extrusion.IsCappedAtTop else 0)
            | (4 if extrusion.IsSolid else 0)
            | (8 if extrusion.IsMiteredAtStart else 0)
            | (16 if extrusion.IsMiteredAtEnd else 0)
        )
        headers, knots, controls = [], [], []
        for index in range(profile_count):
            curve = extrusion.Profile3d(index, 0).ToNurbsCurve()
            if curve is None:
                return None
            k_list = curve.Knots.ToList()
            pts = curve.Points
            p_flags = (1 if curve.IsRational else 0) | (2 if curve.IsClosed else 0)
            headers.extend((int(curve.Degree), p_flags, len(k_list), len(pts)))
            knots.extend(float(k) for k in k_list)
            for point in pts:
                controls.extend((float(point.X), float(point.Y),
                                 float(point.Z), float(point.W)))
    except Exception:  # noqa: BLE001
        return None
    return _native_preview().extrusion_display_descriptor(
        path_start, path_end, path_tangent, cap_count, ext_flags,
        headers, knots, controls)


def _cache_mesh_arrays(bm, frame):
    """Canonical (frame-local) positions and polygons of a fresh extrusion display mesh.

    Vertex normals are not kept: the published mesh stores none (`bm.to_mesh` and the
    runtime both derive them from the faces), so a hit is rebuilt and re-derived."""
    vertices = _native_preview().extrusion_relocate_points(
        frame, bm.positions().tolist(), to_world=False)
    return vertices, tuple(bm._faces)


def _mesh_array_bytes(arrays):
    vertices, faces = arrays
    return 24 * len(vertices) + 4 * sum(len(f) for f in faces)


def _cached_extrusion_bmesh(arrays, frame):
    vertices, faces = arrays
    bm = _new_bmesh()
    world_vertices = _native_preview().extrusion_relocate_points(
        frame, vertices, to_world=True)
    verts = [bm.verts.new(point) for point in world_vertices]
    for indices in faces:
        try:
            bm.faces.new(tuple(verts[i] for i in indices))
        except ValueError:
            pass
    _recalc_normals(bm)
    bm.normal_update()
    _shade_smooth(bm)
    return bm


def _get_cached_extrusion(key, frame):
    global _EXTRUSION_DISPLAY_CACHE_HITS, _EXTRUSION_DISPLAY_CACHE_MISSES
    entry = _EXTRUSION_DISPLAY_CACHE.pop(key, None)
    if entry is None:
        _EXTRUSION_DISPLAY_CACHE_MISSES += 1
        return None
    _EXTRUSION_DISPLAY_CACHE[key] = entry
    _EXTRUSION_DISPLAY_CACHE_HITS += 1
    return _cached_extrusion_bmesh(entry[0], frame)


def _store_cached_extrusion(key, arrays):
    global _EXTRUSION_DISPLAY_CACHE_BYTES
    size = _mesh_array_bytes(arrays)
    if size > _EXTRUSION_DISPLAY_CACHE_MAX_BYTES:
        return
    old = _EXTRUSION_DISPLAY_CACHE.pop(key, None)
    if old is not None:
        _EXTRUSION_DISPLAY_CACHE_BYTES -= old[1]
    while (_EXTRUSION_DISPLAY_CACHE
           and (_EXTRUSION_DISPLAY_CACHE_BYTES + size > _EXTRUSION_DISPLAY_CACHE_MAX_BYTES
                or len(_EXTRUSION_DISPLAY_CACHE) >= _EXTRUSION_DISPLAY_CACHE_MAX_ENTRIES)):
        _key, (_arrays, old_size) = _EXTRUSION_DISPLAY_CACHE.popitem(last=False)
        _EXTRUSION_DISPLAY_CACHE_BYTES -= old_size
    _EXTRUSION_DISPLAY_CACHE[key] = (arrays, size)
    _EXTRUSION_DISPLAY_CACHE_BYTES += size


def brep_to_bmesh(brep, nu: int = 32, nv: int = 32, trim_planar: bool = False,
                  adaptive: bool = False):
    """Sample every face of a brep into one bmesh.

    Non-planar faces (and, by default, every face) are grid-sampled over their
    full parametric domain. All primitive breps we build have UNTRIMMED
    non-planar faces, so that grid is exact for them.

    When ``trim_planar`` is True -- the DISPLAY path, for primitive breps -- each
    PLANAR face is instead triangulated inside its trim loop (see
    ``_add_trimmed_planar_face``). That is what stops a capped extrusion drawing
    its bounding rectangle over a circular or polygonal cap. Any planar face the
    triangulator cannot resolve (holes, a
    non-simple boundary) falls back to the grid.

    When ``adaptive`` is True (also display-only) each curved face's grid density
    is chosen per direction from the chord tolerance (``_surface_axis_params``): a
    cylinder gets ~50 facets around but only one up its straight height, so it
    reads round without a 32x32 grid. Booleans call this with the defaults
    (``trim_planar=False``, ``adaptive=False``, fixed 32x32) so their input
    meshing -- and every boolean test -- is unchanged.
    """
    bm = _new_bmesh()
    for face in brep.Faces:
        if trim_planar:
            try:
                if face.IsPlanar() and _add_trimmed_planar_face(bm, brep, face):
                    continue
            except Exception:  # noqa: BLE001
                pass            # any trouble -> fall through to the grid below
        if adaptive:
            us = _surface_axis_params(face, 0, CURVE_CHORD_TOL)
            vs = _surface_axis_params(face, 1, CURVE_CHORD_TOL)
            if us is None or vs is None:
                continue   # refused by name (`last_surface_display_refusal`): no grid
        else:
            us = _uniform_params(face.Domain(0), nu)
            vs = _uniform_params(face.Domain(1), nv)
        _build_grid(bm, face, us, vs)

    _recalc_normals(bm)
    _shade_smooth(bm)
    return bm


def _display_is_mesh_derived(brep) -> bool:
    """Whether ``brep``'s faces really ARE facets, independent of face count.

    A SubD/NURBS conversion can contain thousands of degree-4 patches. A former
    ``len(Faces) > 64`` shortcut called those mesh-derived and sampled each curved patch at
    only its four corners, visibly changing the surface. Provenance wins when present; an
    untagged foreign brep must independently look tessellated *and* consist of mesh facets.
    """
    k = _kernel()
    if k.representation_of(brep) == k.MESH_DERIVED:
        return True
    try:
        if brep.GetUserString(k.DOCUMENT_FORM_KEY) == "triangulated":
            return True
    except Exception:  # noqa: BLE001
        pass
    try:
        return bool(k.looks_tessellated(brep) and _faces_are_mesh_facets(brep))
    except Exception:  # noqa: BLE001
        return False


def _display_density(brep) -> int:
    """Legacy fixed density: one sample only for verified facet geometry.

    Analytic breps use the adaptive per-face path, regardless of whether they contain 3 or
    3,000 NURBS faces. ``32`` is only its fallback density when adaptive probing fails.
    """
    return 1 if _display_is_mesh_derived(brep) else 32


#: id(master) -> (master, verts (N,3) float64, tris (M,3) uint32, edges (K,2) uint32 or
#: None, 4x4 rigid matrix or None): recent masters' DISPLAY meshes, so a rigidly moved or
#: copied solid is drawn from its source's tessellation instead of re-meshing the same
#: exact shape (an Alt-copy of an 80-face filleted solid spent ~1 s in BRepMesh + weld).
#: Display only: the moved master is still OCCT's exact transform, and the matrix is
#: applied lazily, so carrying an entry across a move is O(1). The master is held so its
#: id cannot be reused while the entry exists; bounded LRU.
#: Bounded by BYTES as well as entries. MEASURED: at 16 entries a 33-solid file evicted
#: every master before it was drawn again, so each Save's preview re-meshed all of them
#: (3.6 s -> 1.6 s with the whole document's display meshes retained).
_DISPLAY_TESS = __import__("collections").OrderedDict()
DISPLAY_TESS_CACHE_SIZE = 1024
DISPLAY_TESS_CACHE_BYTES = 256 * 1024 * 1024
_DISPLAY_TESS_BYTES = [0]
#: counts master display meshes built vs reused (tests assert reuse with it)
DISPLAY_TESS_STATS = {"meshed": 0, "reused": 0}


def _remember_display_tessellation(master, verts, tris, edges):
    import numpy as np

    v = np.asarray(verts, dtype=np.float64).reshape(-1, 3)
    t = np.asarray(tris, dtype=np.uint32).reshape(-1, 3)
    e = None if edges is None else np.asarray(edges, dtype=np.uint32).reshape(-1, 2)
    _store_display_tessellation(master, (master, v, t, e, None))


def _entry_bytes(entry):
    return sum(int(getattr(a, "nbytes", 0)) for a in entry[1:4] if a is not None)


def _store_display_tessellation(master, entry):
    old = _DISPLAY_TESS.pop(id(master), None)
    if old is not None:
        _DISPLAY_TESS_BYTES[0] -= _entry_bytes(old)
    _DISPLAY_TESS[id(master)] = entry
    _DISPLAY_TESS_BYTES[0] += _entry_bytes(entry)
    while len(_DISPLAY_TESS) > 1 and (len(_DISPLAY_TESS) > DISPLAY_TESS_CACHE_SIZE
                                      or _DISPLAY_TESS_BYTES[0] > DISPLAY_TESS_CACHE_BYTES):
        _key, dropped = _DISPLAY_TESS.popitem(last=False)
        _DISPLAY_TESS_BYTES[0] -= _entry_bytes(dropped)


def _carry_display_tessellation(old_master, new_master, matrix):
    """`transform_geometry` moved ``old_master`` rigidly: its display mesh, moved, is
    ``new_master``'s. O(1) -- the composed matrix is applied when the mesh is used."""
    hit = _DISPLAY_TESS.get(id(old_master))
    if hit is None or hit[0] is not old_master:
        return
    from . import native_preview
    composed = native_preview.admit_rigid_display_transform(matrix, hit[4])
    if composed is None:
        return
    _store_display_tessellation(new_master, (new_master, hit[1], hit[2], hit[3], composed))


def _master_tessellation(master):
    """``(verts, tris, real_edges or None)`` of an analytic MASTER's display mesh."""
    hit = _PREFETCH_TESS.pop(id(master), None) if _PREFETCH_TESS else None
    if hit is not None and hit[0] is master:
        # an Open's worker tessellated this very master (`prefetch_document`)
        edges = _rows2(hit[3]) if len(hit) > 3 and hit[3] is not None else None
        verts, tris = _rows3(hit[1]), _rows3(hit[2])
        _remember_display_tessellation(master, verts, tris, edges)
        return verts, tris, edges
    hit = _DISPLAY_TESS.get(id(master))
    if hit is not None and hit[0] is master:
        _DISPLAY_TESS.move_to_end(id(master))
        DISPLAY_TESS_STATS["reused"] += 1
        verts = hit[1]
        if hit[4] is not None:
            import numpy as np
            from . import native_preview
            flat = native_preview.apply_rigid_display_vertices(verts, hit[4])
            verts = np.frombuffer(flat, dtype=np.float64).reshape(-1, 3)
        return verts, hit[2], hit[3]
    DISPLAY_TESS_STATS["meshed"] += 1
    verts, tris, edges = display_tessellation(master)
    _remember_display_tessellation(master, verts, tris, edges)
    hit = _DISPLAY_TESS[id(master)]
    return hit[1], hit[2], hit[3]


def _master_bmesh(master):
    """The display mesh of an analytic MASTER: OCCT's tessellation, welded, smooth-shaded
    with its hard edges kept -- what the triangulated proxy used to be drawn from."""
    return _tessellation_bmesh(*_master_tessellation(master))


def display_tessellation(master):
    """``(verts, tris, real_edges)`` -- THE display mesh of an analytic master, welded:
    what `_master_bmesh` draws and an Open's workers prefetch. Never the geometry."""
    return _weld_tessellation_edges(*_occt().tessellate_with_edges(master))


def _rows2(flat):
    return list(zip(flat[0::2], flat[1::2]))


def _tessellation_bmesh(verts, tris, edges=None):
    """`_master_bmesh`'s mesh from a welded tessellation.

    With ``edges``—vertex pairs on the solid's real edges—the mesh is split exactly at
    those boundaries. Shaded mode can then draw brep edges while each face remains smooth
    up to its boundary. Without explicit edges, the angle-based ``_weld_shading`` fallback
    is used and can expose extra sliver boundaries on curved walls.
    """
    import numpy as np

    bm = DisplayMeshSpec()
    bm.set_triangles(verts, tris)
    _recalc_normals(bm)
    if edges is None:
        _weld_shading(bm)
        return bm
    pairs = edges if not isinstance(edges, zip) else list(edges)
    bm.split_edges = np.asarray(pairs, dtype=np.uint32).reshape(-1, 2)
    bm.step(OP_SPLIT_LISTED)
    _recalc_normals(bm)
    _shade_smooth(bm)
    return bm


def geometry_to_bmesh(geom, *, prepared_display=None):
    """Dispatch geometry to a display bmesh; prepared data is explicit, never document geometry."""
    if prepared_display is not None:
        # Deliberately outside the legacy fallback handler: cancellation, stale master
        # bindings and worker failures must never restart synchronous meshing.
        bm = prepared_display.bmesh(_kernel().master_of(geom))
        frame = picture_frame(geom) if isinstance(geom, r3.Brep) else None
        if frame is not None:
            _apply_picture_uvs(bm, frame)
        return bm
    frame = picture_frame(geom) if isinstance(geom, r3.Brep) else None
    # a master-backed object is drawn from its MASTER. Its document form may now be
    # exact polysurface (trimmed NURBS faces the grid sampler cannot honour) or a
    # triangulated proxy; either way the master is the geometry.
    master = (_kernel().master_of(geom)
              if isinstance(geom, (r3.Brep, r3.Extrusion)) else None)
    source = geom
    native_extrusion_cache = None
    if isinstance(geom, r3.Extrusion) and master is None:
        native_extrusion_cache = _extrusion_display_descriptor(geom)
        if native_extrusion_cache is not None:
            cached = _get_cached_extrusion(native_extrusion_cache[0],
                                            native_extrusion_cache[1])
            if cached is not None:
                return cached
    if master is not None and _occt() is not None:
        try:
            from .display_prepare import DisplayPreparationError
        except ImportError:  # loaded standalone by actual-host probes
            from display_prepare import DisplayPreparationError
        try:
            bm = _master_bmesh(master)
        except DisplayPreparationError:
            raise
        except Exception:  # noqa: BLE001
            # Some very small clockwise trim loops produce no OCCT triangles. Fall back
            # to drawing the brep's own faces so the object remains visible.
            bm = None
        if bm is not None:
            if frame is not None:
                _apply_picture_uvs(bm, frame)
            return bm
    if isinstance(geom, r3.Extrusion):
        # No master (OCCT missing, or declined): draw its BREP form -- caps, holes and
        # every side face. Falling through to the surface path below drew only the
        # extrusion's first profile swept, omitting caps and holes.
        brep = geom.ToBrep(True)
        if brep is not None:
            geom = brep
    if frame is not None:
        # a Picture is planar faces only -- triangulated inside their trims, with
        # UVs from the stored frame so the image is registered to the surface
        bm = brep_to_bmesh(geom, 1, 1, trim_planar=True)
        _apply_picture_uvs(bm, frame)
        return bm
    if (isinstance(geom, r3.Brep)
            and (id(geom) in _DECLINED_ANALYTIC or _has_holes(geom))
            and _occt() is not None):
        # A brep can fail solid adoption while every trimmed NURBS face remains exact.
        # Draw that sewn shell through OCCT, but do not register it as a master: it
        # is still refused for manufacturing operations until it becomes airtight.
        try:
            hit = None
            if _PREFETCH_DECLINED:
                lst = _PREFETCH_DECLINED.get(curve_fingerprint(source))
                hit = lst.pop() if lst else None
            if hit is not None:
                bm = _tessellation_bmesh(_rows3(hit[0]), _rows3(hit[1]),
                                          _rows2(hit[2]) if len(hit) > 2 else None)
            else:
                shape = _occt().shape_from_brep_data(
                    brep_data(geom), sew_tolerance=max(_DOC_TOLERANCE[0] or 0.0, 1e-6))
                bm = _master_bmesh(shape)
            if len(bm.faces):
                return bm
            bm.free()
        except Exception:  # noqa: BLE001
            pass
    if isinstance(geom, r3.Brep):
        nu = _display_density(geom)
        # For analytic breps (nu > 1): honour trimmed caps AND size the grid
        # adaptively per face, so a cylinder reads round (~50 facets around, 1 up
        # its straight height) instead of a fixed 32x32. Mesh-breps
        # (nu == 1) are already an exact grid of flat patches -- resampling or
        # ear-clipping them would be slow and pointless; see `_display_density`.
        analytic = nu > 1
        bm = brep_to_bmesh(geom, nu, nu, trim_planar=analytic, adaptive=analytic)
        if native_extrusion_cache is not None and analytic:
            _store_cached_extrusion(
                native_extrusion_cache[0],
                _cache_mesh_arrays(bm, native_extrusion_cache[1]))
        if not analytic:
            # A mesh-brep (a boolean result) is thousands of LONE faces --
            # brep_to_bmesh leaves each its own vertex island, so smooth shading can
            # average no normals and a unioned cylinder looks faceted. Weld across
            # the smooth joins and keep only the sharp creases.
            _weld_shading(bm)
        return bm
    if isinstance(geom, r3.Mesh):
        return mesh_to_bmesh(geom)
    if isinstance(geom, r3.Text):
        return text_to_bmesh(geom)
    # A bare point is a single vertex (no edges, no faces). It is checked before
    # the curve path because a Point is not a Curve and would otherwise raise.
    if isinstance(geom, r3.Point):
        bm = _new_bmesh()
        loc = geom.Location
        bm.verts.new((loc.X, loc.Y, loc.Z))
        return bm
    # Surfaces expose Domain(int); curves do not.
    try:
        geom.Domain(0)
        return surface_to_bmesh(geom)
    except TypeError:
        pass
    if isinstance(geom, r3.Curve):
        return curve_display_bmesh(geom)
    raise TypeError(f"unsupported geometry type: {type(geom).__name__}")


# ---------------------------------------------------------------------------
# Curves are drawn by the APP, not by Blender.
#
# In a 5,494-curve model, a pane frame while orbiting spent most of its time syncing
# thousands of separate Blender objects. Hiding those objects from Blender's view-layer
# drawing reduced the frame cost substantially. Every display object with no
# FACES (curves, point objects, annotation outlines) is linked into CURVE_COLLECTION,
# whose LAYER collection is hidden in every view layer, and ui.py draws all of them in
# a few batched draw calls (`ui.draw_curves`). The objects still exist, select, carry a
# matrix and update their meshes exactly as before -- Blender just never draws them.
#
# Two consequences every reader of Blender state must respect:
#  * `bpy.context.selected_objects` does NOT list them -> `selected_display_objects`;
#  * `ob.visible_get` is False for them               -> `display_visible(ob)`.
# ---------------------------------------------------------------------------

CURVE_COLLECTION = "narwhal_curves"

#: Listeners told which app-drawn display objects changed (their mesh or matrix), as a
#: set of names. ui.py's curve pass registers here.
#:
#: Patched Blender builds keep curve-collection objects outside the dependency graph.
#: Such objects emit no ``depsgraph_update_post`` event when their mesh or matrix changes,
#: so every writer explicitly notifies listeners here.
DISPLAY_CHANGE_LISTENERS = []


def note_display_changed(names, removed=False):
    """Tell the curve pass that these display objects' mesh or matrix changed (or, with
    `removed`, that they are about to be deleted)."""
    if isinstance(names, str):
        names = (names,)
    names = [n for n in names if n]
    if not names:
        return
    for fn in list(DISPLAY_CHANGE_LISTENERS):
        try:
            fn(names, removed) if removed else fn(names)
        except Exception:  # noqa: BLE001
            pass


def app_drawn_ok():
    """Whether Blender exposes the app-drawn collection property.

    ``Collection.narwhal_app_drawn`` is retained as the internal compatibility identifier.
    """
    import bpy

    return hasattr(bpy.types.Collection, "bl_rna") and (
        "narwhal_app_drawn" in bpy.types.Collection.bl_rna.properties)


def curve_collection(create=True):
    """The collection of app-drawn (face-less) display objects, hidden from Blender's
    own drawing in every view layer. Created lazily; None if absent and not `create`."""
    import bpy

    coll = bpy.data.collections.get(CURVE_COLLECTION)
    if coll is None and not create:
        return None
    _app_collection_native(CURVE_COLLECTION, app_drawn_ok())
    return bpy.data.collections.get(CURVE_COLLECTION)


def is_app_drawn(ob) -> bool:
    """True for a display object Blender does not draw (it lives in CURVE_COLLECTION)."""
    try:
        return any(c.name == CURVE_COLLECTION for c in ob.users_collection)
    except Exception:  # noqa: BLE001  (a removed object)
        return False


def local_box_corners(ob):
    """`ob.bound_box` -- the 8 local-space corners -- read from the MESH for an app-drawn
    object. `bound_box` reads Blender's evaluated-bounds cache, and with the patched
    Blender an app-drawn object is never evaluated (`app_drawn_ok`); the cache
    still answers from the original mesh, but that is an implementation detail this does
    not lean on."""
    if not is_app_drawn(ob):
        return [tuple(c) for c in ob.bound_box]
    me = getattr(ob, "data", None)
    n = len(me.vertices) if me is not None else 0
    if not n:
        return [(0.0, 0.0, 0.0)] * 8
    import numpy as np

    co = np.empty(n * 3, dtype=np.float32)
    me.vertices.foreach_get("co", co)
    co = co.reshape(-1, 3)
    lo, hi = co.min(axis=0), co.max(axis=0)
    return [(float((hi if i & 4 else lo)[0]), float((hi if i & 2 else lo)[1]),
             float((hi if i & 1 else lo)[2])) for i in range(8)]


def display_visible(ob) -> bool:
    """Is `ob` SHOWN on screen -- by Blender or by the app's curve pass?

    The replacement for `ob.visible_get` wherever the question is "is it shown /
    pickable": Blender reports False for every object in the hidden curve collection,
    although the app draws them. Such an object is shown when it is in the view layer,
    not `hide_viewport` (document Hide, a layer switched off) and not `hide_get`.
    """
    try:
        if ob.visible_get():
            return True
        if ob.hide_viewport or not is_app_drawn(ob):
            return False
        return not ob.hide_get()
    except Exception:  # noqa: BLE001  (not in this view layer / removed)
        return False


def view_layer_selected():
    """Every selected object of the view layer (curves included), as a list.

    (Blender 5.2, -b): right after `bpy.data.objects.remove`, iterating
    `view_layer.objects.selected` yields None for the removed object until the view
    layer re-syncs its bases -- which reading `objects.active` does. So: sync, then
    filter. A list, so callers may deselect while walking it.
    """
    import bpy

    objs = bpy.context.view_layer.objects
    _ = objs.active                    # re-syncs the bases (see above)
    return [ob for ob in objs.selected if ob is not None]


def selected_display_objects():
    """The selected display objects, curves included.

    `bpy.context.selected_objects` lists only objects Blender itself can see, so it
    silently drops app-drawn curves; the view layer's own selection includes them.
    Hidden objects (`hide_viewport` /
    `hide_get`) are filtered out, which is what `selected_objects` did for them.
    """
    out = []
    for ob in view_layer_selected():
        try:
            if ob.hide_viewport or ob.hide_get():
                continue
        except Exception:  # noqa: BLE001
            continue
        out.append(ob)
    return out


class blender_sees_curves:
    """Context manager: let Blender's OWN operators see the app-drawn objects.

    `view3d.view_all` / `view_selected` (the Zoom command) consider only objects
    Blender draws, so Zoom Extents on a curves-only file framed nothing. This un-hides
    the curve collection's layer collection for the duration (with a view-layer update
    so the operators see the new visibility) and hides it again afterwards.
    """

    def __enter__(self):
        import bpy

        self._lcs = []
        self._coll = None
        coll = curve_collection(create=False)
        if coll is None:
            return self
        vl = bpy.context.view_layer
        for lc in vl.layer_collection.children:
            if lc.collection == coll and lc.hide_viewport:
                lc.hide_viewport = False
                self._lcs.append(lc)
        # the patched Blender keeps these objects out of evaluation; the framing
        # operators read evaluated bounds, so put them back in for the duration
        if app_drawn_ok() and coll.narwhal_app_drawn:
            coll.narwhal_app_drawn = False
            self._coll = coll
        if self._lcs or self._coll is not None:
            vl.update()
        return self

    def __exit__(self, *exc):
        import bpy

        for lc in self._lcs:
            lc.hide_viewport = True
        if self._coll is not None:
            self._coll.narwhal_app_drawn = True
        if self._lcs or self._coll is not None:
            try:
                bpy.context.view_layer.update()
            except Exception:  # noqa: BLE001
                pass
        return False


def bmesh_to_object(name: str, bm, collection=None, *, allocations=None):
    """Publish a producer's recorded display mesh as an object, through the runtime.

    A mesh with NO faces (a curve, a point) goes into the app-drawn CURVE_COLLECTION,
    which Blender never draws -- see the block above. An optional operation-local
    allocation ledger receives handles immediately, before linking/callbacks can fail or
    another document can take over.
    """
    if not _is_spec(bm) or collection is not None:
        # the Python BMesh publication was retired (docs/NATIVE_SCENE_PUBLICATION.md §6)
        raise TypeError(f"{name}: display meshes are recorded and published by the "
                        "runtime; a BMesh or an explicit collection is no longer accepted")
    return publish_display_spec(name, bm, allocations=allocations)


# ---------------------------------------------------------------------------
# Native scene publication (blocker A5, docs/NATIVE_SCENE_PUBLICATION.md)
#
# The only display path: every display mesh is RECORDED and published by the runtime's
# exported `nh_scene_publish_mesh` (host_core C++ + Rust check), with no Python BMesh, and
# every scene write below goes through the same service. DISPLAY data only, never
# document geometry. Python remains only because the callers are still Python; this is
# the ctypes boundary to the native service. A runtime without it is refused at startup.
# ---------------------------------------------------------------------------

_NATIVE_SCENE_STATUS = {1: "malformed request", 2: "ABI version mismatch",
                        3: "beyond the runtime's mesh limits",
                        4: "unknown scene or object", 5: "not on the main thread",
                        6: "the runtime failed", 9: "nothing to draw",
                        10: "the face-less collection is missing"}
_NATIVE_SCENE = None


class NativeScenePublishUnavailable(RuntimeError):
    """Native publication was requested but this runtime does not provide it."""


class NativeScenePublishRefused(RuntimeError):
    """The native service refused a display mesh; nothing was added to the scene."""


def require_native_scene_service():
    """At startup: bind EVERY native scene entry point now. Raises
    `NativeScenePublishUnavailable` naming what is missing, so a stale runtime is refused
    once instead of failing object by object."""
    _native_scene()
    _native_lifecycle()
    return True


def _executable_module():
    """The running executable as a ctypes library, where the scene service is exported.
    POSIX: ``dlopen(NULL)``. Windows: ``CDLL(None)`` cannot name the executable, so wrap
    the module handle ``GetModuleHandleW(NULL)`` returns (the .exe's export table)."""
    import ctypes as c
    import sys

    if sys.platform != "win32":
        return c.CDLL(None)
    from ctypes import wintypes

    kernel32 = c.WinDLL("kernel32", use_last_error=True)
    kernel32.GetModuleHandleW.argtypes = [wintypes.LPCWSTR]
    kernel32.GetModuleHandleW.restype = wintypes.HMODULE
    handle = kernel32.GetModuleHandleW(None)
    if not handle:
        raise NativeScenePublishUnavailable(
            f"native scene publication: GetModuleHandleW(NULL) failed ({c.get_last_error()})")
    return c.CDLL(sys.executable, handle=handle)


def _native_scene():
    """``(function, part type, request type, result type)`` bound to the executable."""
    global _NATIVE_SCENE
    if _NATIVE_SCENE is None:
        import ctypes as c

        class Part(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("positions", c.c_void_p), ("face_offsets", c.c_void_p),
                        ("face_indices", c.c_void_p), ("loose_edges", c.c_void_p),
                        ("split_edges", c.c_void_p), ("uv_frame", c.c_void_p),
                        ("matrix", c.c_void_p), ("program", c.c_void_p),
                        ("vertex_count", c.c_uint64), ("face_count", c.c_uint64),
                        ("loose_edge_count", c.c_uint64), ("split_edge_count", c.c_uint64),
                        ("program_length", c.c_uint32), ("flags", c.c_uint32),
                        ("descendants", c.c_uint32), ("reserved", c.c_uint32),
                        ("weld_distance", c.c_double), ("sharp_angle", c.c_double),
                        ("dissolve_angle", c.c_double)]

        class Request(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("scene", c.c_char_p), ("name", c.c_char_p),
                        ("faceless_collection", c.c_char_p), ("parts", c.c_void_p),
                        ("transform", c.c_void_p), ("part_count", c.c_uint64),
                        ("mode", c.c_uint32), ("flags", c.c_uint32)]

        class Result(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("vertices", c.c_uint32), ("edges", c.c_uint32),
                        ("faces", c.c_uint32), ("session_uid", c.c_uint32),
                        ("object_name", c.c_char * 256), ("mesh_name", c.c_char * 256)]

        try:
            function = _executable_module().nh_scene_publish_mesh
        except AttributeError:
            raise NativeScenePublishUnavailable(
                "native scene publication is not in this runtime: the executable does not "
                "export nh_scene_publish_mesh") from None
        function.argtypes = [c.POINTER(Request), c.POINTER(Result)]
        function.restype = c.c_int32
        _NATIVE_SCENE = (function, Part, Request, Result)
    return _NATIVE_SCENE


def geometry_display_spec(geom, *, prepared_display=None):
    """`geometry_to_bmesh`'s display mesh of `geom`, recorded for the runtime."""
    with recording_display():
        if prepared_display is None:
            return geometry_to_bmesh(geom)
        return geometry_to_bmesh(geom, prepared_display=prepared_display)


def curve_display_spec(curve, tolerance=None, seg_cache=None):
    """`curve_display_bmesh`'s edge chain, recorded for the runtime."""
    with recording_display():
        return curve_display_bmesh(curve, tolerance, seg_cache)


def _spec_parts(spec, Part):
    """The preorder part array of `spec` and the buffers it points into."""
    if __package__:
        from . import native_preview
    else:
        import native_preview
    return native_preview.build_mesh_part_tree(spec, Part, DisplayMeshGroup)


def _publish(spec, *, name, scene=None, faceless=None, replace=False, transform=None,
             require_vertices=False, mesh_only=False):
    """One `nh_scene_publish_mesh` call: ``(status, result)``."""
    import ctypes as c

    import numpy as np

    function, Part, Request, Result = _native_scene()
    try:
        parts, keep = _spec_parts(spec, Part)
    except _native_preview().PreviewInputError:
        return 1, Result()
    request = Request()
    request.version, request.size = 1, c.sizeof(Request)
    request.scene = scene.encode() if scene is not None else None
    request.name = name.encode()
    request.faceless_collection = faceless.encode() if faceless is not None else None
    request.parts, request.part_count = c.addressof(parts), len(parts)
    if transform is not None:
        matrix = np.ascontiguousarray(transform, dtype=np.float32)
        keep.append(matrix)
        request.transform = matrix.ctypes.data
    request.mode = 2 if mesh_only else 1 if replace else 0
    request.flags = 1 if require_vertices else 0
    result = Result()
    result.version, result.size = 1, c.sizeof(Result)
    status = function(c.byref(request), c.byref(result))
    del keep
    return status, result


def _refused(name, status):
    return NativeScenePublishRefused(
        f"native display publication of {name!r} refused: "
        f"{_NATIVE_SCENE_STATUS.get(status, f'status {status}')}; nothing was changed")


def publish_display_mesh(name: str, spec):
    """``mesh = bpy.data.meshes.new(name); bm.to_mesh(mesh)`` for a recorded display mesh:
    the mesh datablock alone, for a caller that builds its own objects (the library
    thumbnail scene). Raises `NativeScenePublishRefused` naming the status."""
    import bpy

    status, result = _publish(spec, name=name, mesh_only=True)
    if status != 0:
        raise _refused(name, status)
    mesh = bpy.data.meshes.get(result.mesh_name.decode())
    if mesh is None or mesh.session_uid != result.session_uid:
        raise NativeScenePublishRefused(
            f"native display publication of {name!r}: the runtime reported a mesh "
            "that is not in the scene")
    return mesh


def publish_display_spec(name: str, spec, *, allocations=None, require_vertices=False):
    """Publish a recorded display mesh as a new object; return it.

    The object `bmesh_to_object(name, <the producer's BMesh>)` makes: in the scene
    collection, or -- face-less -- in the app-drawn `CURVE_COLLECTION`, noted for the
    curve pass. Raises `NativeScenePublishUnavailable` or `NativeScenePublishRefused`
    (``require_vertices``: a composition without vertices) -- never a silent return to
    the Python path.
    """
    import bpy

    scene = bpy.context.scene.name
    faceless = not spec.has_faces()
    if faceless:
        curve_collection()                 # as bmesh_to_object does before linking
    status, result = _publish(spec, name=name, scene=scene, faceless=CURVE_COLLECTION,
                              require_vertices=require_vertices)
    if status == 10:                       # every recorded face collapsed: rare
        curve_collection()
        faceless = True
        status, result = _publish(spec, name=name, scene=scene, faceless=CURVE_COLLECTION,
                                  require_vertices=require_vertices)
    if status != 0:
        raise _refused(name, status)
    ob = bpy.data.objects.get(result.object_name.decode())
    if ob is None or ob.session_uid != result.session_uid:
        raise NativeScenePublishRefused(
            f"native display publication of {name!r} reported an object that is not there")
    if allocations is not None:
        allocations["meshes"].append(ob.data)
        allocations["objects"].append(ob)
    if result.faces == 0:
        if not faceless:
            curve_collection()
        note_display_changed(ob.name)
    return ob


def replace_display_spec(ob, spec, transform=None):
    """Write a recorded display mesh into `ob`'s existing mesh (`bm.to_mesh(ob.data)`),
    after `bm.transform(transform)` when given. Raises like `publish_display_spec`."""
    status, result = _publish(spec, name=ob.name, replace=True, transform=transform)
    if status != 0:
        raise _refused(ob.name, status)
    if result.session_uid != ob.session_uid:
        raise NativeScenePublishRefused(
            f"native display replacement of {ob.name!r} wrote another object")


# --- S2: object lifecycle, placement and display state ----------------------------------

OWNER_OBJECT, OWNER_MESH, OWNER_COLLECTION = 1, 2, 3
_VALUE_KINDS = {"bool": 1, "matrix": 2, "idp_bool": 3, "idp_int": 4, "idp_double": 5,
                "idp_string": 6}
_NATIVE_LIFECYCLE = None


def _native_lifecycle():
    """The runtime's S2 entry points and their request types."""
    global _NATIVE_LIFECYCLE
    if _NATIVE_LIFECYCLE is None:
        import ctypes as c

        class Property(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("owner", c.c_char_p), ("property", c.c_char_p),
                        ("text", c.c_char_p), ("matrix", c.c_void_p),
                        ("number", c.c_double), ("owner_type", c.c_uint32),
                        ("kind", c.c_uint32), ("flag", c.c_uint32), ("reserved", c.c_uint32)]

        class ObjectNew(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("scene", c.c_char_p), ("name", c.c_char_p), ("mesh", c.c_char_p),
                        ("reserved", c.c_uint64)]

        class Remove(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("objects", c.c_void_p), ("count", c.c_uint64),
                        ("flags", c.c_uint32), ("reserved", c.c_uint32)]

        class Collection(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("scene", c.c_char_p), ("name", c.c_char_p),
                        ("flags", c.c_uint32), ("reserved", c.c_uint32)]

        _function, _Part, _Request, Result = _native_scene()
        exe = _executable_module()
        try:
            functions = {name: getattr(exe, f"nh_scene_{name}") for name in
                         ("set_properties", "object_new", "remove", "app_collection",
                          "append_material", "select", "rna_set", "data_new",
                          "data_remove", "polylines", "render")}
        except AttributeError as exc:
            raise NativeScenePublishUnavailable(
                f"native scene lifecycle is not in this runtime: {exc}") from None
        functions["set_properties"].argtypes = [c.POINTER(Property), c.c_uint64]
        functions["object_new"].argtypes = [c.POINTER(ObjectNew), c.POINTER(Result)]
        functions["remove"].argtypes = [c.POINTER(Remove), c.POINTER(c.c_uint64)]
        functions["app_collection"].argtypes = [c.POINTER(Collection)]

        class Material(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("mesh", c.c_char_p), ("material", c.c_char_p), ("image", c.c_char_p),
                        ("color", c.c_double * 4), ("kind", c.c_uint32),
                        ("reserved", c.c_uint32)]

        functions["append_material"].argtypes = [c.POINTER(Material), c.POINTER(c.c_uint32)]
        functions["Material"] = Material

        class Select(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("deselect", c.c_void_p), ("deselect_count", c.c_uint64),
                        ("select", c.c_void_p), ("select_count", c.c_uint64),
                        ("active", c.c_char_p), ("flags", c.c_uint32),
                        ("reserved", c.c_uint32)]

        functions["select"].argtypes = [c.POINTER(Select), c.POINTER(c.c_uint64)]
        functions["Select"] = Select

        class Rna(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("owner", c.c_char_p), ("path", c.c_char_p), ("text", c.c_char_p),
                        ("values", c.c_void_p), ("owner_code", c.c_uint32),
                        ("kind", c.c_uint32), ("value_count", c.c_uint32),
                        ("reserved", c.c_uint32)]

        class DataNew(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("name", c.c_char_p), ("kind", c.c_char_p),
                        ("code", c.c_uint32), ("reserved", c.c_uint32)]

        class DataRemove(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("names", c.c_void_p), ("codes", c.c_void_p),
                        ("count", c.c_uint64), ("reserved", c.c_uint64)]

        class Polylines(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("curve", c.c_char_p), ("points", c.c_void_p),
                        ("segments", c.c_uint64), ("reserved", c.c_uint64)]

        class Render(c.Structure):
            _fields_ = [("version", c.c_uint32), ("size", c.c_uint32),
                        ("scene", c.c_char_p), ("flags", c.c_uint32),
                        ("reserved", c.c_uint32)]

        functions["rna_set"].argtypes = [c.POINTER(Rna), c.c_uint64]
        functions["data_new"].argtypes = [c.POINTER(DataNew), c.POINTER(Result)]
        functions["data_remove"].argtypes = [c.POINTER(DataRemove)]
        functions["polylines"].argtypes = [c.POINTER(Polylines)]
        functions["render"].argtypes = [c.POINTER(Render)]
        functions.update(Rna=Rna, DataNew=DataNew, DataRemove=DataRemove,
                         Polylines=Polylines, Render=Render)
        for key, function in functions.items():
            if not isinstance(function, type):
                function.restype = c.c_int32
        _NATIVE_LIFECYCLE = (functions, Property, ObjectNew, Remove, Collection, Result)
    return _NATIVE_LIFECYCLE


def set_display_properties(entries):
    """Write ``(owner_type, owner_name, kind, property, value)`` entries natively, in order
    -- the attribute (``ob.show_wire = v``) and item (``ob[key] = v``) assignments the
    Python display code made. ``kind`` is a `_VALUE_KINDS` key; a matrix value is a 4x4
    `mathutils.Matrix`. Raises `NativeScenePublishRefused` naming the status."""
    import ctypes as c

    functions, Property, *_rest = _native_lifecycle()
    entries = list(entries)
    if not entries:
        return
    keep, batch = [], (Property * len(entries))()
    for slot, (owner_type, owner, kind, prop, value) in zip(batch, entries):
        slot.version, slot.size = 1, c.sizeof(Property)
        slot.owner, slot.property = owner.encode(), prop.encode()
        slot.owner_type, slot.kind = owner_type, _VALUE_KINDS[kind]
        if kind in ("bool", "idp_bool"):
            slot.flag = 1 if value else 0
        elif kind == "matrix":
            matrix = _matrix16(value)
            keep.append(matrix)
            slot.matrix = matrix.ctypes.data
        elif kind == "idp_string":
            slot.text = str(value).encode()
        else:
            slot.number = float(value)
    status = functions["set_properties"](batch, len(entries))
    if status != 0:
        raise _refused(entries[0][1], status)


def new_shared_object(name, mesh):
    """``bpy.data.objects.new(name, mesh)`` linked to the scene collection, natively."""
    import ctypes as c

    import bpy

    functions, _P, ObjectNew, _R, _C, Result = _native_lifecycle()
    request = ObjectNew(1, c.sizeof(ObjectNew), bpy.context.scene.name.encode(),
                        name.encode(), mesh.name.encode(), 0)
    result = Result()
    result.version, result.size = 1, c.sizeof(Result)
    status = functions["object_new"](c.byref(request), c.byref(result))
    if status != 0:
        raise _refused(name, status)
    return bpy.data.objects[result.object_name.decode()]


REMOVE_ORPHANS, REMOVE_ORPHANS_MESH_ONLY, REMOVE_UNUSED_MESHES = 1, 3, 4


def _remove_native(names, flags=REMOVE_ORPHANS):
    """Delete objects by name (``flags``: their orphaned data, or only orphaned meshes),
    or -- ``REMOVE_UNUSED_MESHES`` -- the named meshes that have no users. Returns the
    number deleted; a stale name refuses the whole batch before anything is deleted."""
    import ctypes as c

    functions, _P, _O, Remove, _C, _R = _native_lifecycle()
    encoded = [n.encode() for n in names]
    array = (c.c_char_p * len(encoded))(*encoded)
    request = Remove(1, c.sizeof(Remove), c.cast(array, c.c_void_p), len(encoded), flags, 0)
    removed = c.c_uint64(0)
    status = functions["remove"](c.byref(request), c.byref(removed))
    if status != 0:
        raise _refused(names[0], status)
    return removed.value


def set_matrix_world(ob, matrix):
    """``ob.matrix_world = matrix``, through the runtime."""
    set_display_properties([(OWNER_OBJECT, ob.name, "matrix", "matrix_world", matrix)])


def remove_objects_from_scene(objects):
    """``objects.remove(ob, do_unlink=True)`` then ``meshes.remove`` of each mesh left
    without users, one native batch (other data kinds stay)."""
    import bpy

    obs = [ob for ob in objects if ob is not None]
    for ob in obs:
        note_display_changed([ob.name], removed=is_app_drawn(ob))
    if obs:
        _remove_native([ob.name for ob in obs], REMOVE_ORPHANS_MESH_ONLY)


# --- S6: the library thumbnail scene --------------------------------------------------

def _id_code(a, b):
    return ord(a) | ord(b) << 8


_DATA = {"objects": _id_code("O", "B"), "meshes": _id_code("M", "E"),
         "curves": _id_code("C", "U"), "cameras": _id_code("C", "A"),
         "materials": _id_code("M", "A"), "worlds": _id_code("W", "O"),
         "scenes": _id_code("S", "C")}


_COLLECTION_OF = {"Object": "objects", "Mesh": "meshes", "Curve": "curves",
                  "Camera": "cameras", "Material": "materials", "World": "worlds",
                  "Scene": "scenes"}


def _code_of(datablock):
    """``(bpy.data collection, runtime ID code)`` of a thumbnail-scene datablock."""
    collection = _COLLECTION_OF.get(type(datablock).__name__)
    if collection is None:
        raise TypeError(f"not a thumbnail-scene datablock: {datablock!r}")
    return collection, _DATA[collection]


def new_data(collection, name, kind=None):
    """``bpy.data.<collection>.new(name[, kind])``, through the runtime."""
    import bpy

    import ctypes as c

    functions = _native_lifecycle()[0]
    DataNew, Result = functions["DataNew"], _native_lifecycle()[5]
    request = DataNew(1, c.sizeof(DataNew), name.encode(),
                      kind.encode() if kind is not None else None, _DATA[collection], 0)
    result = Result()
    result.version, result.size = 1, c.sizeof(Result)
    status = functions["data_new"](c.byref(request), c.byref(result))
    if status != 0:
        raise _refused(name, status)
    made = getattr(bpy.data, collection).get(result.mesh_name.decode())
    if made is None or made.session_uid != result.session_uid:
        raise NativeScenePublishRefused(f"native {collection}.new({name!r}) lost its result")
    return made


def new_object(scene, name, data):
    """``ob = bpy.data.objects.new(name, data); scene.collection.objects.link(ob)``."""
    import bpy

    import ctypes as c

    functions, _P, ObjectNew, _R, _C, Result = _native_lifecycle()
    collection, code = _code_of(data)
    request = ObjectNew(1, c.sizeof(ObjectNew), scene.name.encode(), name.encode(),
                        data.name.encode(), 0 if collection == "meshes" else code)
    result = Result()
    result.version, result.size = 1, c.sizeof(Result)
    status = functions["object_new"](c.byref(request), c.byref(result))
    if status != 0:
        raise _refused(name, status)
    return bpy.data.objects[result.object_name.decode()]


def set_rna(datablock, writes):
    """``datablock.<path> = value`` for each ``(path, value)``, in order; natively one
    checked-whole batch. Values: bool, int, float, a float sequence, a str (enum
    identifier or string), or a datablock / None for an ID pointer."""
    from functools import reduce

    import ctypes as c

    import numpy as np

    functions = _native_lifecycle()[0]
    Rna = functions["Rna"]
    owner_code = _code_of(datablock)[1]
    batch, keep = (Rna * len(writes))(), []
    for slot, (path, value) in zip(batch, writes):
        slot.version, slot.size = 1, c.sizeof(Rna)
        slot.owner, slot.path, slot.owner_code = datablock.name.encode(), path.encode(), owner_code
        if value is None or hasattr(value, "session_uid"):
            slot.kind = 5
            slot.text = value.name.encode() if value is not None else None
            continue
        if isinstance(value, str):
            slot.kind, slot.text = 4, value.encode()
            continue
        kind = 1 if isinstance(value, bool) else 2 if isinstance(value, int) else 3
        numbers = np.array([float(v) for v in value] if kind == 3 and not isinstance(
            value, float) else [float(value)], dtype=np.float64)
        keep.append(numbers)
        slot.kind, slot.values, slot.value_count = kind, numbers.ctypes.data, len(numbers)
    status = functions["rna_set"](batch, len(writes))
    if status != 0:
        raise _refused(datablock.name, status)


def append_material(data, material):
    """``data.materials.append(material)`` (a mesh or curve), through the runtime."""
    kind = 4 if _code_of(data)[0] == "curves" else 3
    append_display_material(data, kind, material.name)


def curve_polylines(curve, segments):
    """One POLY spline per ``((x, y, z), (x, y, z))`` segment, as
    ``splines.new('POLY'); points.add(1); point.co = (*co, 1)``."""
    segments = list(segments)
    import ctypes as c

    import numpy as np

    functions = _native_lifecycle()[0]
    Polylines = functions["Polylines"]
    points = np.array([v for seg in segments for co in seg for v in co], dtype=np.float64)
    request = Polylines(1, c.sizeof(Polylines), curve.name.encode(),
                        points.ctypes.data if len(points) else None, len(segments), 0)
    status = functions["polylines"](c.byref(request))
    if status != 0:
        raise _refused(curve.name, status)


def render_still(scene):
    """``bpy.ops.render.render(write_still=True, scene=scene.name)``."""
    import bpy

    import ctypes as c

    functions = _native_lifecycle()[0]
    Render = functions["Render"]
    status = functions["render"](c.byref(Render(1, c.sizeof(Render), scene.name.encode(), 1, 0)))
    if status != 0:
        raise RuntimeError(f"the thumbnail render of {scene.name!r} failed (status {status})")


def remove_data(datablocks):
    """``bpy.data.<collection>.remove(datablock)`` for each, in order."""
    import bpy

    datablocks = [d for d in datablocks if d is not None]
    import ctypes as c

    functions = _native_lifecycle()[0]
    DataRemove = functions["DataRemove"]
    names = [d.name.encode() for d in datablocks]
    codes = (c.c_uint32 * max(len(names), 1))(*[_code_of(d)[1] for d in datablocks])
    array = (c.c_char_p * max(len(names), 1))(*names)
    request = DataRemove(1, c.sizeof(DataRemove), c.cast(array, c.c_void_p),
                         c.cast(codes, c.c_void_p), len(names), 0)
    status = functions["data_remove"](c.byref(request))
    if status != 0:
        raise _refused((names or [b"data"])[0].decode(), status)


_KEEP_ACTIVE = object()


def apply_selection(deselect=(), select=(), active=_KEEP_ACTIVE):
    """``ob.select_set(False)`` for each of ``deselect``, ``ob.select_set(True)`` for each
    of ``select`` (a refused one skipped), then -- when given -- ``view_layer.objects
    .active = active`` (None clears it; a refusal ignored). Objects or names, through
    the runtime. Returns how many select_set calls took effect."""
    import bpy

    import ctypes as c

    functions = _native_lifecycle()[0]
    Select = functions["Select"]

    def names(obs):
        encoded = [(o if isinstance(o, str) else o.name).encode() for o in obs]
        return encoded, (c.c_char_p * max(len(encoded), 1))(*encoded)

    off, off_array = names(deselect)
    on, on_array = names(select)
    set_active = active is not _KEEP_ACTIVE
    target = None
    if set_active and active is not None:
        target = (active if isinstance(active, str) else active.name).encode()
    request = Select(1, c.sizeof(Select), c.cast(off_array, c.c_void_p), len(off),
                     c.cast(on_array, c.c_void_p), len(on), target,
                     1 if set_active else 0, 0)
    applied = c.c_uint64(0)
    status = functions["select"](c.byref(request), c.byref(applied))
    if status != 0:
        raise _refused((on or off or [b"selection"])[0].decode(), status)
    return applied.value


def append_display_material(mesh, kind, material, *, color=None, image=None):
    """Append the layer (``kind`` 1, ``color`` rgba) or Picture (2, absolute ``image``)
    display material named ``material`` to ``mesh``, creating it as the Python display
    code does when no material has that name. Returns False when the Picture's image
    could not be read (the material is untextured)."""
    import ctypes as c

    functions = _native_lifecycle()[0]
    Material = functions["Material"]
    request = Material(1, c.sizeof(Material), mesh.name.encode(), material.encode(),
                       image.encode() if image is not None else None,
                       (c.c_double * 4)(*(color or (0.0, 0.0, 0.0, 0.0))), kind, 0)
    flags = c.c_uint32(0)
    status = functions["append_material"](c.byref(request), c.byref(flags))
    if status != 0:
        raise _refused(mesh.name, status)
    return not flags.value & 1


def _app_collection_native(name, app_drawn):
    import ctypes as c

    import bpy

    functions, _P, _O, _R, Collection, _Res = _native_lifecycle()
    request = Collection(1, c.sizeof(Collection), bpy.context.scene.name.encode(),
                         name.encode(), 1 if app_drawn else 0, 0)
    status = functions["app_collection"](c.byref(request))
    if status != 0:
        raise _refused(name, status)


def rebuild_object_mesh(obj_name: str, geom) -> bool:
    """Re-tessellate one existing display object *in place*, from `geom`.

    The full `NarwhalContext.rebuild_display` deletes and recreates EVERY Blender
    object in the document and re-tessellates the whole model. A control-point
    drag calls it on every frame, so dragging one point would otherwise re-tessellate
    the entire scene on every update.

    This updates a single object: it writes a fresh bmesh into that object's
    EXISTING `mesh` datablock (`bm.to_mesh(ob.data)`) rather than making a new
    mesh or a new object. Two consequences matter:

    * No object or datablock is deleted or created, so **no held reference goes
      stale** -- which is the exact failure mode `rebuild_display` is documented
      for (a drag holds the dragged object). The material slots the layer colour
      lives in are on the datablock, so they survive too.
    * The object's position stays baked in the mesh; `matrix_world` is left
      untouched (still the (0,0,0) translation the Gumball, snaps and pickers all
      assume). This function never writes `ob.location` / `ob.matrix_world`.

    Returns False when no object named `obj_name` exists, so the caller can fall
    back to the full rebuild instead of silently doing nothing. Returns True
    after a successful in-place update.
    """
    import bpy

    ob = bpy.data.objects.get(obj_name)
    if ob is None or ob.data is None:
        return False
    with recording_display():
        if isinstance(geom, r3.PolyCurve):
            # (what `geometry_to_bmesh` does for any curve) with the object's segment
            # cache: an in-place edit is usually a grip drag, re-run on every mouse move
            bm = curve_display_bmesh(geom, seg_cache=_seg_cache_for(ob.name))
        else:
            bm = geometry_to_bmesh(geom)
    replace_display_spec(ob, bm)
    if isinstance(geom, r3.Curve):
        set_display_properties([(OWNER_MESH, ob.data.name, "idp_double",
                                 CURVE_DISPLAY_TOL_KEY, display_tolerance(geom))])
    ob.data.update()
    note_display_changed(ob.name)
    return True


def remove_display_objects(objects):
    """Delete Blender objects `objects` (and meshes left without users) in one batch.

    Individual `bpy.data.objects.remove` calls repeatedly scan scene relations;
    `bpy.data.batch_remove` performs that work together."""
    import bpy

    obs = [ob for ob in objects if ob is not None]
    if not obs:
        return 0
    note_display_changed([ob.name for ob in obs if is_app_drawn(ob)], removed=True)
    _remove_native([ob.name for ob in obs])
    return len(obs)


def refresh_display_objects(ctx, changes) -> bool:
    """Bring the display in step with an UNDO / REDO that changed only some objects.

    `changes` is `NarwhalModel.last_restore`: ``{"removed": {id: display name},
    "added": [id,...]}``. The display objects of removed (and replaced) objects are
    deleted, the added ones are made exactly as `rebuild_display` makes them
    (`ctx._make_display_object`), and every other display object -- unchanged in the
    document -- is left alone. Name counters are re-from the document's names,
    as `rebuild_display` derives them. `changes` None means the whole table was
    replaced: every display object is removed in one batch, then `ctx.rebuild_display`.

    Incremental refresh avoids deleting and re-tessellating every display object when only
    a subset changed. Returns False only without bpy (headless), so the caller can perform
    its own rebuild.
    """
    import re

    try:
        import bpy
    except ImportError:
        return False

    if changes is None:
        remove_display_objects(list(bpy.data.objects))
        ctx.rebuild_display()
        return True
    model = ctx.model
    gone = [bpy.data.objects.get(n) for n in (changes.get("removed") or {}).values() if n]
    remove_display_objects(gone)
    added = changes.get("added") or []
    if added:
        layers = model.layers()
        table = model.file.Objects
        for oid in added:
            fobj = table.FindId(oid)
            if fobj is None:
                continue
            a = fobj.Attributes
            name = a.Name or ""
            if not name:
                continue
            try:
                maker = getattr(ctx, "_make_file_object_display", None)
                if callable(maker):
                    maker(fobj, layers)
                else:
                    ctx._make_display_object(fobj.Geometry, name, int(a.LayerIndex),
                                             fobj=fobj, layers=layers)
            except Exception as exc:  # noqa: BLE001
                # As rebuild_display: one bad object (e.g. a Picture whose saved frame
                # is non-finite) never aborts the others, but it is NAMED, never dropped
                # silently.
                try:
                    from .state import app_state
                    app_state.log(f"Undo/Redo: skipped {name}: {exc}")
                except Exception:  # noqa: BLE001 -- standalone loads have no app state
                    pass
                continue
            model.register_blender_object(oid, name)
    counters = {}
    for name in model._blender_names.values():
        m = re.match(r"^(.*?)(\d+)$", name or "")
        if m and int(m.group(2)) > counters.get(m.group(1), 0):
            counters[m.group(1)] = int(m.group(2))
    ctx.counters = counters
    return True


def retessellate_curve_for_view(obj_name, curve, pixels_per_unit,
                                pixel_tol=None) -> bool:
    """Re-tessellate ONE curve's display object at the current zoom.

    `pixels_per_unit` is the viewport scale (screen pixels per world unit); the
    curve is drawn to a SCREEN chord tolerance (`tessellate.screen_segments_for`),
    so zooming in adds segments and the curve never facets. Reuses 's in-place
    path -- it writes a fresh bmesh into the EXISTING datablock, touching no other
    object and creating/deleting nothing -- so a scroll never re-tessellates the
    document. The viewport layer (ui.py) owns the trigger and the zoom level; this
    is the pure, mesh-level half it calls. Returns False if no such object exists.

    THRESHOLD: the caller should gate this with `tessellate.should_retessellate`
    (also pure/tested) so it only fires on a real zoom change, not every frame.
    """
    import bpy

    ob = bpy.data.objects.get(obj_name)
    if ob is None or ob.data is None:
        return False
    try:
        from . import tessellate
    except ImportError:  # support direct-file loading outside the package
        import tessellate
    pt = tessellate.SCREEN_PIXEL_TOL if pixel_tol is None else pixel_tol
    world_tol = pt / pixels_per_unit if pixels_per_unit > 0.0 else CURVE_CHORD_TOL
    bm = curve_display_spec(curve, world_tol)
    # Document curves are in world coordinates, while mesh vertices are object-local.
    # A deferred Gumball commit keeps the old local mesh and carries the committed
    # transform on the display object; re-tessellating the already-transformed document
    # curve under that matrix would apply the move a second time. Preserve the matrix and
    # express the fresh tessellation in its local space before uploading it.
    matrix = ob.matrix_world
    inverse = None if matrix.is_identity else matrix.inverted_safe()
    # `bm.to_mesh` tags the mesh's geometry for the depsgraph itself, which is all a
    # face-less display mesh needs. No `Mesh.update`: it re-tags the mesh broadly and
    # makes the next dependency-graph evaluation unnecessarily expensive on each zoom step.
    replace_display_spec(ob, bm, None if inverse is None else _matrix16(inverse))
    set_display_properties([(OWNER_MESH, ob.data.name, "idp_double",
                             CURVE_DISPLAY_TOL_KEY, float(world_tol))])
    note_display_changed(ob.name)
    return True


def apply_document_visibility(model):
    """Show/hide each display object from its document `ObjectAttributes.Mode`.

    the reference CAD application's `Hide`/`Show`/`Lock`/`Unlock` write `Mode` on the document object, but
    the viewport also has to obey it: a **Hidden** object must not be drawn, and a
    **Locked** one must STAY drawn (locking is not hiding -- the reference CAD application draws locked
    objects and merely makes them unpickable; the unpickable half is `ui.py`'s and
    is left alone here). `rebuild_display` (commands.py, the command layer's) draws
    every object regardless of Mode, so it should call this once at the end, and
    each of the four visibility commands should call it after mutating Mode -- a
    one-line hook each, the same ready-to-wire shape as `rebuild_object_mesh`. This function OWNS only the drawing decision.

    Walks the File3dm object table and matches Blender objects by name, setting
    `hide_viewport`/`hide_render`. A hidden object thus contributes nothing to the
    view but is NOT deleted, so `Show` restores it instantly with no
    re-tessellation and no stale reference. Returns the number hidden.

    a Locked object is drawn NORMALLY here -- the reference CAD application greys it, but the grey
    is a display-colour setting we have not plumbed, so "drawn, not greyed yet".
    """
    import bpy

    file3dm = getattr(model, "file", None)
    if file3dm is None:
        return 0
    hidden_value = int(r3.ObjectMode.Hidden)
    hidden = 0
    native = []
    for fobj in file3dm.Objects:
        name = fobj.Attributes.Name or ""
        if not name:
            continue
        ob = bpy.data.objects.get(name)
        if ob is None:
            continue
        is_hidden = int(fobj.Attributes.Mode) == hidden_value
        native += [(OWNER_OBJECT, ob.name, "bool", "hide_viewport", is_hidden),
                   (OWNER_OBJECT, ob.name, "bool", "hide_render", is_hidden)]
        if is_hidden:
            hidden += 1
    if native:
        set_display_properties(native)
    return hidden


# ---------------------------------------------------------------------------
# Solid constructors (verified rhino3dm 8.35.0 signatures)
# ---------------------------------------------------------------------------

def make_line(p1, p2):
    return r3.LineCurve(r3.Point3d(*p1), r3.Point3d(*p2)).ToNurbsCurve()


def make_point(location):
    """A single point object at world `location` (the command behavior).

    A point is a *location*, not a plane-dependent shape, so there is no CPlane
    to build in -- the picked point IS the object. `r3.Point` is rhino3dm's point
    object; it round-trips through a File3dm and `geometry_to_bmesh` draws it as
    a single vertex (verified: Point.Location survives a save/reload).
    """
    return r3.Point(r3.Point3d(*location))


# ---------------------------------------------------------------------------
# Construction-plane-aware building
#
# Picking resolves a point through the active CPlane, but construction must also
# orient plane-dependent geometry in that frame:
# `r3.Circle(Point3d, radius)` always builds in world XY, and rhino3dm 8.35.0 has
# NO plane overload (verified: only `Circle(radius)` and `Circle(center, radius)`).
# So a circle drawn on Front got a correct centre and a world-XY plane -- edge-on
# in the very viewport you drew it in.
#
# `make_line`/`make_polyline` are built from real 3D points, which is why Line
# always worked on Front and Circle never did.
#
# Build the shape canonically in world XY about the origin, then map it onto the
# target frame with `Transform.PlaneToPlane`. This preserves the intended centre,
# orientation, and dimensions on any construction plane.
# ---------------------------------------------------------------------------

def _r3_plane(origin, frame):
    """Our `cplane.CPlane` frame + a world origin -> an ``r3.Plane``.

    Only the frame's axes are taken from `frame`; the origin is passed separately
    because the caller has already resolved it to a world point (the picked
    centre), which is generally NOT the CPlane's own origin.
    """
    return r3.Plane(r3.Point3d(*origin),
                    r3.Vector3d(*frame.xaxis),
                    r3.Vector3d(*frame.yaxis))


def _world_xy_at_origin():
    """The canonical frame shapes are built in before being mapped onto a CPlane."""
    return r3.Plane(r3.Point3d(0.0, 0.0, 0.0),
                    r3.Vector3d(1.0, 0.0, 0.0),
                    r3.Vector3d(0.0, 1.0, 0.0))


def to_plane(geom, center, plane):
    """Move `geom` (built in world XY about the origin) onto `plane` at `center`.

    Returns `geom` mutated in place (rhino3dm transforms in place) for chaining.
    A `plane` of ``None`` means "world XY", so callers can pass the active CPlane
    straight through without branching.
    """
    if plane is None:
        xform = r3.Transform.Translation(float(center[0]), float(center[1]),
                                        float(center[2]))
    else:
        xform = r3.Transform.PlaneToPlane(_world_xy_at_origin(),
                                         _r3_plane(center, plane))
    geom.Transform(xform)
    return geom


def make_circle(center, radius, plane=None):
    """A circle of `radius` at world `center`, lying in `plane` (the active CPlane).

    With `plane=None` this is the old world-XY behaviour, so existing callers and
    saved files are unaffected.
    """
    crv = r3.Circle(float(radius)).ToNurbsCurve()   # world XY, about the origin
    return to_plane(crv, center, plane)


def make_polyline(points, degree: int = 3, closed: bool = False):
    pts = [r3.Point3d(*p) for p in points]
    # cubic needs >=4 control points; fall back to quadratic / polyline
    if len(pts) < 2:
        raise ValueError("polyline needs at least 2 points")
    if closed:
        return _make_periodic_curve(pts, degree)
    deg = min(degree, len(pts) - 1)
    crv = r3.NurbsCurve.CreateControlPointCurve(pts, max(1, deg))
    if crv is None or not crv.IsValid:
        crv = r3.PolylineCurve(pts).ToNurbsCurve()
    return crv


def _make_periodic_curve(points, degree: int = 3):
    """A SMOOTH closed (periodic) curve through `points`.

    A clamped curve forced through a repeated seam point creates a visible C0 corner.
    rhino3dm has no ``MakePeriodic``, and the clamped builder
    (``CreateControlPointCurve``) cannot
    express a periodic knot vector (it always clamps, forcing interpolation of the
    seam), so the curve is built by hand: WRAP the first `degree` control points and
    lay down a UNIFORM (unclamped) knot vector, which is what makes the seam periodic.
    seam tangent 0.0 deg, matching curvature across the seam (G2),
    `IsPeriodic == True`, and the curve does NOT interpolate its control net.

    A periodic degree-d curve needs at least d control points, so the degree is
    dropped to fit when fewer are given; a closed curve below a triangle (3 points)
    is refused by name -- there is nothing to enclose.
    """
    if len(points) < 3:
        raise ValueError(
            f"a closed (periodic) curve needs at least 3 points (got {len(points)})")
    deg = max(1, min(int(degree), len(points)))   # periodic degree-d needs >= d pts
    ctrl = list(points) + list(points[:deg])      # wrap the first `deg` points
    c = r3.NurbsCurve(3, False, deg + 1, len(ctrl))   # dim, rational, ORDER, cvCount
    for i, p in enumerate(ctrl):
        c.Points[i] = r3.Point4d(p.X, p.Y, p.Z, 1.0)
    for i in range(len(c.Knots)):
        c.Knots[i] = float(i)                     # uniform -> unclamped -> periodic
    if not c.IsValid:
        raise ValueError("periodic curve construction produced an invalid curve")
    return c


def make_interpolated_curve(points, degree: int = 3, style=None, closed: bool = False, *, polyline: bool = False):
    """A curve PASSING THROUGH `points` -- what `InterpCrv` builds.

    (the command behavior): *"The InterpCrv command draws a curve **through**
    selected locations in space... Curve matches input."* That is a different command from
    `Curve`, which *"draws a curve from **control point** locations"* and is what:func:`make_polyline` builds.

    THE BUG THIS FIXES: `InterpCrv` called `make_polyline(pts, degree=3)`, i.e. rhino3dm's
    `CreateControlPointCurve`, so the curve was smooth but did NOT pass through the picked
    points. on a 6-point sample, the old route missed them by **1.5865 units**.
    rhino3dm has no interpolation primitive, so the algorithm lives in
    `narwhal3d/interpolate.py`.

    `closed=True` builds the closed periodic cubic through every distinct point
    (if the closing endpoint repeats the start point within `1e-12`, the trailing
    duplicate is normalized away). Only degree 3 is built closed.
    `polyline=True` asks Rust to detect and normalize a repeated closing endpoint;
    the default open and explicit periodic interpolation contracts are unchanged.
    """
    interp = _interpolate()
    if style is None:
        style = interp.DEFAULT_KNOT_STYLE
    pts = None
    if polyline:
        pts, closed = interp.normalize_closed_polyline(points)
    if closed:
        if int(degree) != 3:
            raise ValueError(
                f"InterpCrv: closed interpolation at degree {degree} is not implemented "
                f"yet; closed curves are built at degree 3")
        if pts is None:
            pts, _ = interp.normalize_closed_polyline(points)
        return interp.interpolate_closed_curve(pts, style=style)
    return interp.interpolate_curve(points if pts is None else pts, degree=degree, style=style)


def make_box(corner1, corner2, height, plane=None):
    """Box from two base corners + height, built in `plane`.

    The corners arrive as WORLD points (already resolved through the CPlane), so
    they are first expressed in the plane's own coordinates -- otherwise a box
    drawn on Front would take its extent from world X/Y and collapse. The box is
    built axis-aligned in those local coordinates and then mapped onto the frame,
    so `height` runs along the CPlane NORMAL, which is what the reference CAD application means by
    height.

    With `plane=None` this is the original world-XY behaviour.
    """
    if plane is None:
        x0, y0 = min(corner1[0], corner2[0]), min(corner1[1], corner2[1])
        x1, y1 = max(corner1[0], corner2[0]), max(corner1[1], corner2[1])
        bbox = r3.BoundingBox(r3.Point3d(x0, y0, 0.0),
                              r3.Point3d(x1, y1, float(height)))
        brep = r3.Brep.CreateFromBox(r3.Box(bbox))
        # this EARLY RETURN is why the first attempt recorded no recipe for a box --
        # the world-XY path bypassed the recording below entirely, so every boolean
        # involving a box silently fell back to the mesh route.
        _record(brep, "box", r3.Transform.Translation(float(x0), float(y0), 0.0),
                dx=float(x1 - x0), dy=float(y1 - y0), dz=float(height))
        return brep

    u1, v1, _w1 = plane.from_world(corner1)
    u2, v2, _w2 = plane.from_world(corner2)
    u0, u1_ = min(u1, u2), max(u1, u2)
    v0, v1_ = min(v1, v2), max(v1, v2)
    bbox = r3.BoundingBox(r3.Point3d(u0, v0, 0.0),
                          r3.Point3d(u1_, v1_, float(height)))
    brep = r3.Brep.CreateFromBox(r3.Box(bbox))
    # local coordinates are relative to the PLANE ORIGIN, so that is the anchor
    # the recipe is the box AT THE ORIGIN plus the transform that puts it here, so
    # the corner offset has to travel inside the transform.
    base = _plane_xform(plane.origin, plane)
    shift = r3.Transform.Translation(float(u0), float(v0), 0.0)
    _record(brep, "box", r3.Transform.Multiply(base, shift),
            dx=float(u1_ - u0), dy=float(v1_ - v0), dz=float(height))
    return to_plane(brep, plane.origin, plane)


def make_sphere(center, radius, plane=None):
    if plane is None:
        brep = r3.Sphere(r3.Point3d(*center), float(radius)).ToBrep()
        # a sphere is rotationally symmetric, so only the translation matters.
        _record(brep, "sphere",
                r3.Transform.Translation(float(center[0]), float(center[1]),
                                         float(center[2])),
                radius=float(radius))
        return brep
    brep = r3.Sphere(r3.Point3d(0.0, 0.0, 0.0), float(radius)).ToBrep()
    _record(brep, "sphere", _plane_xform(center, plane), radius=float(radius))
    return to_plane(brep, center, plane)


def make_cylinder(center, radius, height, plane=None):
    """A cylinder of `radius` and `height` at world `center`, built in `plane`.

    The base disc lies in `plane` and the height runs along its normal -- the
    active CPlane. That is what the reference CAD application means by height (the command behavior:
    "The CPlane +Z direction defines the positive direction when you type a
    number to set the height").

    It is built canonically (world XY about the origin, height along +Z) and
    then mapped onto the frame, exactly as `make_circle`/`make_box` do -- the
    old version hard-coded the base to `z=0`, which threw away the z of the
    centre you picked, so a cylinder drawn on Front was in the wrong place and
    the wrong orientation.

    With `plane=None` this is the old world-XY behaviour.
    """
    base = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), float(radius))   # world XY, about origin
    brep = r3.Cylinder(base, float(height)).ToBrep(True, True)
    _record(brep, "cylinder", _plane_xform(center, plane),
            radius=float(radius), height=float(height))
    return to_plane(brep, center, plane)


def make_cone(center, base_radius, height, plane=None, solid=True):
    """A cone (base `base_radius`, `height`) at world `center`, built in `plane`.

    Built canonically -- base disc in world XY about the origin, apex along +Z
    -- then mapped onto `plane` (the active CPlane) at `center`, so the height
    runs along the plane normal (the command behavior: "The CPlane +Z direction is
    the positive direction when you type a number to set the height").

    The old version translated by `(center[0], center[1], 0.0)` only, discarding
    the z of the picked centre and fixing the orientation to world XY.

    `solid` is the reference CAD application's own option (the command behavior: *"Solid --
    Decides if the bottom will be capped to create a solid or open cone"*),
    default Yes as in the reference CAD application.

    CAP ORIENTATION -- this was a real, bug. The profile runs from the
    BASE RIM ``(r,0,0)`` to the APEX ``(0,0,h)``, so in
    ``CreateFromRevSurface(rev, capStart, capEnd)`` the base is **capStart** and
    the apex is capEnd. The flags were passed ``(False, True)``: that asked to cap
    the degenerate apex -- which needs no cap -- and left the BASE DISC OPEN. The
    result was 1 face with ``IsSolid == False``: a cone you cannot manufacture.
    Face topology alone cannot detect a missing lid:

        capStart=False capEnd=True   faces=1  IsSolid=False   <-- the bug
        capStart=True  capEnd=False  faces=2  IsSolid=True    <-- correct

    Capping the apex is a no-op either way, so only capStart carries `solid`.

    With `plane=None` this is the old world-XY behaviour.
    """
    profile = r3.LineCurve(
        r3.Point3d(base_radius, 0, 0), r3.Point3d(0, 0, float(height))
    ).ToNurbsCurve()
    if not solid and _occt() is not None:
        # MEASURED (surfaces matrix): the open cone was a rhino3dm-only surface with no
        # kernel shape, so it could not be moved, booleaned or exported exactly. It is
        # the exact revolve of its profile line, placed on the plane first.
        xf = _plane_xform(center, plane)
        profile.Transform(xf)
        base, top = r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)
        base.Transform(xf)
        top.Transform(xf)
        return make_revolve(profile, (base.X, base.Y, base.Z), (top.X, top.Y, top.Z))
    axis = r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, max(float(height), 1.0) * 2))
    rev = r3.RevSurface.Create(profile, axis, 0.0, 6.283185307179586)
    brep = r3.Brep.CreateFromRevSurface(rev, bool(solid), False)
    # only a CAPPED cone is a solid, so only that one gets a recipe -- an open cone
    # has no volume to boolean and must not pretend otherwise.
    if solid:
        _record(brep, "cone", _plane_xform(center, plane),
                radius=float(base_radius), height=float(height))
    # built at the origin in XY -- map it onto the active CPlane at `center`
    return to_plane(brep, center, plane)


# --------------------------------------------------------------------------
# exact primitives the reference CAD application has and we lacked
# --------------------------------------------------------------------------

def _occt_primitive(label, recipe):
    """Build `recipe` in OCCT and return the document object (master + recipe), or raise
    ValueError naming what is wrong. Every one must come back ONE closed solid."""
    occt = _occt()
    if occt is None:
        raise ValueError(f"{label} needs the OCCT kernel, which is not installed")
    try:
        shape = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(f"{label}: {e}") from e
    if not occt.is_airtight(shape):
        raise ValueError(f"{label}: the result is not a closed solid")
    return occt_backed(shape, recipe)


def make_torus(center, major_radius, minor_radius, plane=None):
    """a TORUS (the command behavior, "draws a torus (doughnut shape)"): the base
    circle of `major_radius` about `center` in `plane`, swept by a circle of `minor_radius`.
    ONE `TORUS` face, volume 2 pi^2 R r^2. Recipe `torus`."""
    return _occt_primitive("Torus", {
        "kind": "torus", "major": float(major_radius), "minor": float(minor_radius),
        "xform": _xform_matrix(_plane_xform(center, plane))})


def make_truncated_cone(center, base_radius, top_radius, height, plane=None, solid=True):
    """a TRUNCATED CONE (the command behavior): base circle in `plane` at
    `center`, the end circle `height` along the plane normal. `{CONE: 1, PLANE: 2}`, volume
    pi h (R^2 + R r + r^2) / 3. Recipe `truncated_cone`.

    `solid=False` is the reference CAD application's Solid=No (the command behavior: *"Solid --
    Caps the top and bottom openings or leave them open"*): the single conical lateral face,
    both circles left open (`{CONE: 1}`, not a solid), lateral area
    pi (R + r) sqrt(h^2 + (R - r)^2). It is the exact revolve of the profile line placed on
    the plane first, so its recipe is a `revolve` and it reloads open, as `make_cone`'s open
    cone does."""
    if not solid:
        r1, r2, h = float(base_radius), float(top_radius), float(height)
        if r1 <= 0.0 or r2 <= 0.0 or h <= 0.0 or abs(r1 - r2) <= 1e-12:
            raise ValueError(
                "TruncatedCone: a truncated cone needs two DIFFERENT positive radii and a "
                f"positive height (got {r1}, {r2}, {h})")
        if _occt() is None:
            raise ValueError("TruncatedCone needs the OCCT kernel, which is not installed")
        xf = _plane_xform(center, plane)
        profile = r3.LineCurve(r3.Point3d(r1, 0, 0), r3.Point3d(r2, 0, h)).ToNurbsCurve()
        profile.Transform(xf)
        base, top = r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)
        base.Transform(xf)
        top.Transform(xf)
        return make_revolve(profile, (base.X, base.Y, base.Z), (top.X, top.Y, top.Z))
    return _occt_primitive("TruncatedCone", {
        "kind": "truncated_cone", "radius": float(base_radius), "top": float(top_radius),
        "height": float(height), "xform": _xform_matrix(_plane_xform(center, plane))})


def make_tube(center, radius_a, radius_b, height, plane=None):
    """a TUBE (the command behavior: the base circle, then "the radius/diameter for the
    second tube wall", then the height). Either radius may be the outer one. `{CYLINDER: 2,
    PLANE: 2}`, volume pi h (R^2 - r^2). Recipe `tube`."""
    ro, ri = max(float(radius_a), float(radius_b)), min(float(radius_a), float(radius_b))
    return _occt_primitive("Tube", {
        "kind": "tube", "outer": ro, "inner": ri, "height": float(height),
        "xform": _xform_matrix(_plane_xform(center, plane))})


def make_ellipsoid(center, rx, ry, rz, plane=None):
    """an ELLIPSOID (the command behavior: "a solid NURBS ellipsoid"; Radius = "the
    half-length of each axis"). `rx`/`ry` lie along the plane's x/y axes, `rz` along its
    normal. Volume 4/3 pi a b c.

    EXACT: a unit `sphere` recipe whose xform is the placement times diag(rx, ry, rz). A
    non-uniform affine map of the sphere's rational NURBS is exact (GTransform), so
    the face is ONE smooth `BSPLINE` -- OCCT has no ellipsoid type -- never facets."""
    a, b, c = float(rx), float(ry), float(rz)
    if min(a, b, c) <= 0.0:
        raise ValueError(f"Ellipsoid: every half-axis must be positive (got {a}, {b}, {c})")
    scale = [a, 0.0, 0.0, 0.0, 0.0, b, 0.0, 0.0, 0.0, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0]
    xf = _mat_mul(_xform_matrix(_plane_xform(center, plane)), scale)
    return _occt_primitive("Ellipsoid", {"kind": "sphere", "radius": 1.0, "xform": xf})


def make_pyramid(center, radius, side_count, height, inscribed=True, plane=None,
                 solid=True):
    """a PYRAMID (the command behavior: "Draw the base polygon" -- `make_polygon`'s
    rules, Inscribed or Circumscribed -- then the apex `height` along the plane normal).
    `{PLANE: n + 1}`, volume A_base h / 3. Recipe `polyhedron`  with world vertices,
    every face wound outward.

    `solid=False` is the reference CAD application's Solid=No: MEASURED (research_all_13 note 119) an "open
    polysurface with 5 surfaces" for a pentagon -- the n side triangles, no base. Recipe
    `polyhedron` with `open: True`; still `{PLANE: n}`, exact."""
    n = int(side_count)
    r, h = float(radius), float(height)
    if n < 3 or r <= 0.0 or h == 0.0:
        raise ValueError(f"Pyramid needs at least 3 sides, a positive radius and a non-zero "
                         f"height (got {n}, {r}, {h})")
    circle = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), r)
    pl = (r3.Polyline.CreateInscribedPolygon(circle, n) if inscribed
          else r3.Polyline.CreateCircumscribedPolygon(circle, n))
    xf = _plane_xform(center, plane)
    pts = []
    for i in range(n):                       # the polyline repeats its first point
        p = r3.Point3d(pl[i].X, pl[i].Y, 0.0)
        p.Transform(xf)
        pts.append([p.X, p.Y, p.Z])
    apex = r3.Point3d(0.0, 0.0, h)
    apex.Transform(xf)
    pts.append([apex.X, apex.Y, apex.Z])
    a = n + 1                                # 1-based apex index
    up = h > 0.0
    base = list(range(n, 0, -1)) if up else list(range(1, n + 1))
    sides = [[i + 1, (i + 1) % n + 1, a] if up else [(i + 1) % n + 1, i + 1, a]
             for i in range(n)]
    if not solid:
        occt = _occt()
        if occt is None:
            raise ValueError("Pyramid needs the OCCT kernel, which is not installed")
        recipe = {"kind": "polyhedron", "vertices": pts, "faces": [[s] for s in sides],
                  "open": True}
        try:
            shape = occt.from_recipe(recipe)
        except Exception as e:  # noqa: BLE001
            raise ValueError(f"Pyramid: {e}") from e
        return occt_backed(shape, recipe)
    faces = [[base]] + [[s] for s in sides]
    return _occt_primitive("Pyramid", {"kind": "polyhedron", "vertices": pts, "faces": faces})


def make_truncated_pyramid(center, base_radius, top_radius, side_count, height,
                           inscribed=True, plane=None, solid=True):
    """a TRUNCATED PYRAMID (exact planar-faced frustum): base polygon in `plane` at
    `center` (Inscribed or Circumscribed), top polygon `height` along the plane normal.
    OURS: the top polygon has the same side count, the same rotation, and the same
    Inscribed/Circumscribed rule as the base, centred on the axis at `height`.

    `solid=True`: `{PLANE: n + 2}`, airtight, volume h / 3 * (A_1 + A_2 + sqrt(A_1 A_2)).
    `solid=False`: `{PLANE: n}`, open side band (no base or top face), recipe `polyhedron`
    with `open: True`. Top radius 0 is refused with a pointer to `Pyramid`; equal radii
    produce an exact prism (`{PLANE: n + 2}`)."""
    n = int(side_count)
    r1, r2, h = float(base_radius), float(top_radius), float(height)
    if n < 3:
        raise ValueError(f"TruncatedPyramid needs at least 3 sides (got {n})")
    if not (math.isfinite(r1) and math.isfinite(r2) and math.isfinite(h)):
        raise ValueError(
            f"TruncatedPyramid needs finite radii and height (got {r1}, {r2}, {h})")
    if r1 <= 0.0:
        raise ValueError(f"TruncatedPyramid: base radius must be positive (got {r1})")
    if r2 == 0.0:
        raise ValueError(
            "TruncatedPyramid: top radius must be positive; use Pyramid for a pointed apex")
    if r2 < 0.0:
        raise ValueError(f"TruncatedPyramid: top radius must be positive (got {r2})")
    if h == 0.0:
        raise ValueError("TruncatedPyramid: height must be non-zero")
    c_base = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), r1)
    pl_base = (r3.Polyline.CreateInscribedPolygon(c_base, n) if inscribed
               else r3.Polyline.CreateCircumscribedPolygon(c_base, n))
    c_top = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), r2)
    pl_top = (r3.Polyline.CreateInscribedPolygon(c_top, n) if inscribed
              else r3.Polyline.CreateCircumscribedPolygon(c_top, n))
    xf = _plane_xform(center, plane)
    pts = []
    for i in range(n):                       # the polyline repeats its first point
        p = r3.Point3d(pl_base[i].X, pl_base[i].Y, 0.0)
        p.Transform(xf)
        pts.append([p.X, p.Y, p.Z])
    for i in range(n):
        p = r3.Point3d(pl_top[i].X, pl_top[i].Y, h)
        p.Transform(xf)
        pts.append([p.X, p.Y, p.Z])
    up = h > 0.0
    base = list(range(n, 0, -1)) if up else list(range(1, n + 1))
    top = list(range(n + 1, 2 * n + 1)) if up else list(range(2 * n, n, -1))
    sides = ([[i + 1, (i + 1) % n + 1, n + (i + 1) % n + 1, n + i + 1]
              if up else [(i + 1) % n + 1, i + 1, n + i + 1, n + (i + 1) % n + 1]
              for i in range(n)])
    if not solid:
        occt = _occt()
        if occt is None:
            raise ValueError("TruncatedPyramid needs the OCCT kernel, which is not installed")
        recipe = {"kind": "polyhedron", "vertices": pts, "faces": [[s] for s in sides],
                  "open": True}
        try:
            shape = occt.from_recipe(recipe)
        except Exception as e:  # noqa: BLE001
            raise ValueError(f"TruncatedPyramid: {e}") from e
        return occt_backed(shape, recipe)
    faces = [[base], [top]] + [[s] for s in sides]
    return _occt_primitive("TruncatedPyramid",
                           {"kind": "polyhedron", "vertices": pts, "faces": faces})


def make_rectangle(corner1, corner2, plane=None):
    """A closed rectangle from two OPPOSITE corners, lying in `plane`.

    The corners arrive as WORLD points (already resolved through the CPlane), so
    they are first expressed in the plane's own coordinates -- otherwise a
    rectangle drawn on Front would take its extent from world X/Y and collapse
    into the same degenerate shape `make_box` used to build.

    The four sides run along the plane's x/y axes, which is exactly what
    `preview.rectangle_polyline` draws, so the preview and the committed geometry
    agree in every viewport. Built as a closed polyline (degree 1): the five
    points are the four corners plus the first corner again, giving a valid closed
    curve (verified: `IsClosed == True`).

    With `plane=None` this is the old world-XY behaviour.

    The rectangle lies in the plane PARALLEL to `plane` through `corner1` -- its
    elevation `w` is kept, never dropped to w=0. DERIVED (as a circle sits at its
    centre's elevation, `make_circle`): a first corner snapped to a point above the
    CPlane draws the rectangle there. Report #151: both corners snapped at z=4.5
    and the rectangle was created at z=0 ("pushed to cplane").
    """
    if plane is None:
        u0, v0 = min(corner1[0], corner2[0]), min(corner1[1], corner2[1])
        u1, v1 = max(corner1[0], corner2[0]), max(corner1[1], corner2[1])
        w = float(corner1[2])
    else:
        u1c, v1c, w = plane.from_world(corner1)
        u2c, v2c, _w2 = plane.from_world(corner2)
        u0, u1 = min(u1c, u2c), max(u1c, u2c)
        v0, v1 = min(v1c, v2c), max(v1c, v2c)
    pts = [plane.to_world(u, v, w) if plane else (u, v, w) for u, v in
           [(u0, v0), (u1, v0), (u1, v1), (u0, v1), (u0, v0)]]
    return make_polyline(pts, degree=1)


def make_rectangle_3point(corner_a, corner_b, side_point, plane=None):
    """A closed rectangle from two ADJACENT corners + a point on the far side.

    This is the reference CAD application's `Rectangle 3Point` mode. (the command behavior):
    "3Point -- Draws the rectangle using two adjacent corner locations and a
    location on the opposite side."

    Two ADJACENT corners define one whole EDGE, at any angle to the CPlane axes,
    so the result is generally NOT axis-aligned and `make_rectangle` (which takes
    two OPPOSITE corners and runs its sides along the plane's x/y axes) cannot
    express it. That is why this is a separate builder: correctly refused to
    ship an axis-aligned stand-in.

    The maths is short and exact (from the sentence above):

    * the first edge is ``b - a``;
    * the width is the distance from `side_point` to the *LINE* through `a`,`b`
      -- not the distance to `b`. "A location on the opposite side" fixes which
      side the rectangle is on and how wide it is, and nothing more: how far
      along the edge that location happens to sit is irrelevant;
    * the other two corners are `a` and `b` displaced by that width along the
      in-plane perpendicular to the edge, on `side_point`'s side (the SIGNED dot
      product carries the side, so no branch is needed).

    All three points arrive as WORLD points (already resolved through the CPlane),
    so they are first expressed in the plane's own coordinates -- exactly as
    `make_rectangle` does -- and the perpendicular is then taken IN THE PLANE.
    A world-space perpendicular would need a normal and would tilt the rectangle
    out of the CPlane in Front/Right (the family of bugs). Any component of an
    input along the plane normal is dropped, which is the same projection
    `make_rectangle` applies.

    Built as a closed degree-1 polyline through the four corners plus the first
    corner again -- the SAME convention as `make_rectangle`, deliberately: showed that closure here means literally coincident seam points, so a second
    convention would be a seam bug waiting to happen.

    Refuses (the explicit-refusal policy: an unimplemented/impossible thing must not look built):

    * ``a == b`` -- no edge, so no rectangle;
    * `side_point` lying ON the line through `a`,`b` -- zero width. A
      zero-width "rectangle" is a degenerate double line, not a rectangle, so
      this raises rather than building one.

    `tol` is rhino3dm has no documented degeneracy threshold for this, and
    the document's absolute tolerance (0.01 mm) is far too coarse -- it would
    refuse legitimately thin rectangles. 1e-9 is a pure numerical-degeneracy
    guard, well below any modelling tolerance.
    """
    tol = 1e-9                                   # - see the docstring

    def local(pt):
        if plane is None:
            return float(pt[0]), float(pt[1])    # world XY, z dropped
        u, v, _w = plane.from_world(pt)
        return u, v

    ax, ay = local(corner_a)
    bx, by = local(corner_b)
    cx, cy = local(side_point)

    ex, ey = bx - ax, by - ay
    edge = math.hypot(ex, ey)
    if edge < tol:
        raise ValueError(
            "3Point rectangle: the two adjacent corners must differ "
            f"(they are {edge:.3g} apart)")

    # in-plane perpendicular to the edge, unit length
    px, py = -ey / edge, ex / edge
    # SIGNED distance from `side_point` to the LINE through a,b -- sign = side
    width = (cx - ax) * px + (cy - ay) * py
    if abs(width) < tol:
        raise ValueError(
            "3Point rectangle: the third point lies on the line through the "
            f"two corners (width {width:.3g}), so there is no rectangle to build")

    dx, dy = px * width, py * width
    corners = [(ax, ay), (bx, by), (bx + dx, by + dy), (ax + dx, ay + dy),
               (ax, ay)]                          # closed: first corner repeated
    pts = [plane.to_world(u, v) if plane else (u, v, 0.0) for u, v in corners]
    return make_polyline(pts, degree=1)


def make_rectangle_edge_midpoint(midpoint, edge_end, side_point, plane=None):
    """A closed rectangle from first-edge midpoint, edge end, and opposite-side pick.

    Delegates exact CPlane corner math to Rust `native_primitive_modes.solve_rect_edge_midpoint`
    (no Python fallback) and builds a closed degree-1 polyline `[P0, P1, P2, P3, P0]`.
    """
    try:
        from . import native_primitive_modes
    except ImportError:
        import native_primitive_modes
    px = tuple(float(c) for c in plane.xaxis) if plane is not None else (1.0, 0.0, 0.0)
    py = tuple(float(c) for c in plane.yaxis) if plane is not None else (0.0, 1.0, 0.0)
    p0, p1, p2, p3 = native_primitive_modes.solve_rect_edge_midpoint(
        midpoint, edge_end, side_point, px, py
    )
    return make_polyline([p0, p1, p2, p3, p0], degree=1)


def make_rounded_rectangle(corners, radius):
    """A closed rectangle whose corners are rounded with TRUE arcs of `radius`.

    (the command behavior): "Rounded -- Rounds the corners of the rectangle
    with arcs or conic sections", sub-option `Corner=Arc`: "Rounded corners are
    circular arcs." This builds the Arc form (Conic is not built).

    `corners` are the four WORLD corners in order around the rectangle (what
    `make_rectangle` / `make_rectangle_3point` produce), so any orientation works and no
    plane is needed: at a right-angle corner C with unit edge directions a, b the arc's
    tangent points are C + r a and C + r b, its centre C + r (a + b). Each arc is a
    rational degree-2 NURBS (`r3.Arc` -> `ToNurbsCurve`), never a polyline.

    Returns a closed `PolyCurve` (line, arc, line, arc,...). `radius == 0` is the plain
    rectangle. Raises ValueError for a radius or one larger than half the
    shorter side (the corners would overlap).
    """
    r = float(radius)
    pts = [tuple(float(c) for c in p) for p in corners]
    if len(pts) != 4:
        raise ValueError("a rounded rectangle needs its four corners")
    sides = [math.dist(pts[i], pts[(i + 1) % 4]) for i in range(4)]
    if r < 0:
        raise ValueError("Rounded rectangle: the corner radius cannot be negative")
    if r > min(sides) / 2.0 + 1e-12:
        raise ValueError(
            f"Rounded rectangle: radius {r:g} is larger than half the shorter side "
            f"({min(sides) / 2.0:g})")
    if r == 0.0:
        return make_polyline(pts + [pts[0]], degree=1)

    def unit(a, b):
        d = math.dist(a, b)
        return tuple((b[k] - a[k]) / d for k in range(3))

    def at(p, u, s):
        return tuple(p[k] + u[k] * s for k in range(3))

    arcs = []                     # (start tangent point, arc, end tangent point)
    for i in range(4):
        c, prev, nxt = pts[i], pts[i - 1], pts[(i + 1) % 4]
        a, b = unit(c, prev), unit(c, nxt)
        t0, t1 = at(c, a, r), at(c, b, r)
        centre = tuple(c[k] + r * (a[k] + b[k]) for k in range(3))
        mid = at(centre, unit(centre, c), r)
        arc = r3.Arc(r3.Point3d(*t0), r3.Point3d(*mid), r3.Point3d(*t1)).ToNurbsCurve()
        arcs.append((t0, arc, t1))
    pc = r3.PolyCurve()
    for i in range(4):
        _t0, arc, t1 = arcs[i]
        pc.Append(arc)
        nxt_t0 = arcs[(i + 1) % 4][0]
        if math.dist(t1, nxt_t0) > 1e-12:          # a side shorter than 2r has no line
            pc.Append(r3.LineCurve(r3.Point3d(*t1), r3.Point3d(*nxt_t0)))
    return pc


def make_ellipse(center, axis1, axis2, plane=None):
    """An ellipse: `center` + the two ENDPOINTS of its semi-axes.

    `axis1` and `axis2` are world points, each the end of one semi-axis from `center`. the reference CAD application's default flow is "pick the center, pick the end of the
    first axis, pick the end of the second axis" (the command behavior), so this
    is the natural signature.

    rhino3dm 8.35.0 has NO `Ellipse` constructor (the type exists but
    cannot be instantiated, and `TryGetEllipse` on a scaled circle returns None),
    so the working route -- verified: `PointAt` evaluates to true ellipse points
    -- is an affine map of a unit circle. A unit circle in world XY is
    ``(cos t, sin t, 0)``; the affine sends that to
    ``center + cos t * u + sin t * v`` where ``u``/``v`` are the two semi-axis
    vectors. The matrix rows are therefore the three components of u, of v, and
    of the zero z-axis (the circle is flat), with the translation column the
    center. `Transform` Mij fields are settable.

    `plane` is accepted for signature parity with the other builders but is not
    used: the axes are already world vectors, so the ellipse is fully 3D and
    inherently plane-independent.
    """
    u = (axis1[0] - center[0], axis1[1] - center[1], axis1[2] - center[2])
    v = (axis2[0] - center[0], axis2[1] - center[1], axis2[2] - center[2])
    crv = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 1.0).ToNurbsCurve()
    t = r3.Transform.Identity()
    t.M00 = u[0]; t.M01 = v[0]; t.M02 = 0.0; t.M03 = center[0]
    t.M10 = u[1]; t.M11 = v[1]; t.M12 = 0.0; t.M13 = center[1]
    t.M20 = u[2]; t.M21 = v[2]; t.M22 = 0.0; t.M23 = center[2]
    t.M30 = 0.0;  t.M31 = 0.0;  t.M32 = 0.0;  t.M33 = 1.0
    crv.Transform(t)
    return crv


def make_polygon(center, radius, side_count, inscribed=True, plane=None):
    """A regular polygon of `radius` and `side_count` sides at world `center`.

    `inscribed` (the reference CAD application's default) means the CORNERS touch an imaginary circle of
    the given radius; `circumscribed` means the MIDPOINTS of the sides do
    (the command behavior: "Inscribed -- the corners of the sides touch an
    imaginary circle of a specified radius"). The two differ by a factor of
    ``cos(pi/n)`` in the apothem, so the radius you type is the one the user
    meant, not a value we silently chose.

    Built with `Polyline.CreateInscribedPolygon` / `CreateCircumscribedPolygon`
    (both take a `Circle` and a side count, verified), converted to a closed
    NURBS curve, then mapped onto the active CPlane exactly as the other
    builders do.

    With `plane=None` the polygon lies in world XY, translated to `center`.
    """
    circle = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), float(radius))
    if inscribed:
        pl = r3.Polyline.CreateInscribedPolygon(circle, int(side_count))
    else:
        pl = r3.Polyline.CreateCircumscribedPolygon(circle, int(side_count))
    # MEASURED (research_all_13 #112): the result is a "Closed polyline with 5 points." --
    # a polyline curve, not a degree-1 NURBS.
    crv = r3.PolylineCurve([pl[i] for i in range(pl.Count)])
    return to_plane(crv, center, plane)


def make_arc(start, point_on_arc, end, plane=None):
    """An arc through three points: `start`, `point_on_arc`, `end`.

    This is the reference CAD application's default mode (the command behavior: "Pick the start point. Pick
    the end point. Pick a point on the arc"), and `r3.Arc` has a matching
    three-point constructor `Arc(startPoint, pointOnInterior, endPoint)`. `NurbsCurve.CreateFromArc` turns it into a curve.

    The three points are already world coordinates (resolved through the CPlane
    by the caller), so no `to_plane` is applied -- the arc is inherently 3D, in
    the plane those three points define.

    Raises `ValueError` when the points are collinear: they cannot define an arc,
    and the constructor would return a degenerate result we must not ship.
    """
    # the two edge vectors from `start`; their cross product is zero when the
    # three points are collinear, in which case no arc exists.
    e1 = (point_on_arc[0] - start[0], point_on_arc[1] - start[1], point_on_arc[2] - start[2])
    e2 = (end[0] - start[0], end[1] - start[1], end[2] - start[2])
    cx = e1[1] * e2[2] - e1[2] * e2[1]
    cy = e1[2] * e2[0] - e1[0] * e2[2]
    cz = e1[0] * e2[1] - e1[1] * e2[0]
    if (cx * cx + cy * cy + cz * cz) < 1e-18:
        raise ValueError("the three points are collinear and cannot define an arc")
    arc = r3.Arc(r3.Point3d(*start), r3.Point3d(*point_on_arc), r3.Point3d(*end))
    if arc is None or not arc.IsValid:
        raise ValueError("failed to build an arc from the three points")
    crv = r3.NurbsCurve.CreateFromArc(arc)
    if crv is None or not crv.IsValid:
        raise ValueError("failed to convert the arc to a curve")
    return crv


def _newell_normal(points):
    """The plane normal of a planar polygon/sample loop (Newell's method). Needed because rhino3dm has **no** `Curve.TryGetPlane` (the introspection
    methods are IsPlanar/IsCircle/IsArc/TryGetCircle/..., with no plane getter), yet an
    extrusion's direction IS the profile plane's normal -- `Extrusion.Create(crv, h, True)`
    extrudes along it, and a height reverses it (z 0..5 vs -5..0).

    Newell's method is used rather than one cross product of three points because it is
    stable for nearly-collinear samples, where a single cross product collapses.
    """
    nx = ny = nz = 0.0
    n = len(points)
    for i in range(n):
        ax, ay, az = points[i]
        bx, by, bz = points[(i + 1) % n]
        nx += (ay - by) * (az + bz)
        ny += (az - bz) * (ax + bx)
        nz += (ax - bx) * (ay + by)
    length = (nx * nx + ny * ny + nz * nz) ** 0.5
    if length < 1e-12:
        return None
    return (nx / length, ny / length, nz / length)


def profile_normal(crv, samples=48):
    """The normal of `crv`'s plane, or None when it is not usefully planar."""
    try:
        if crv.IsCircle():
            z = crv.TryGetCircle().Plane.ZAxis
            return (z.X, z.Y, z.Z)
    except Exception:  # noqa: BLE001
        pass
    try:
        d = crv.Domain
        pts = []
        for i in range(samples):
            t = d.T0 + (d.T1 - d.T0) * i / float(samples)
            p = crv.PointAt(t)
            pts.append((p.X, p.Y, p.Z))
        return _newell_normal(pts)
    except Exception:  # noqa: BLE001
        return None


def curve_recipe(crv):
    """Serialize a planar profile `crv` for a recipe, or None if it cannot be carried.

    Recognised BY TYPE first, because the type decides what OCCT builds and therefore
    whether the result is analytic. A circle rebuilt as a generic B-spline extrudes to a
    `SURFACEOFEXTRUSION` whose volume is
    **3.2 % wrong**, while the same circle rebuilt as a `Geom_Circle` extrudes to
    `{CYLINDER: 1, PLANE: 2}` with **0.00e+00** error. So a circle must travel as a circle.

    Control points are divided by their weight on the way out: a rhino3dm `Point4d` stores
    X/Y/Z **premultiplied by W** for curves as well as surfaces (- the corner pole
    of a radius-5 circle reads 5.0 but is really 5*sqrt(2) = 7.0711). Storing the raw values
    would make every rational profile silently too small.
    """
    try:
        if crv.IsCircle():
            ci = crv.TryGetCircle()
            c, z = ci.Center, ci.Plane.ZAxis
            return {"ctype": "circle", "radius": float(ci.Radius),
                    "center": [c.X, c.Y, c.Z], "normal": [z.X, z.Y, z.Z]}
    except Exception:  # noqa: BLE001
        pass
    try:
        # An ARC before the generic path: a trimmed circle keeps a pipe exactly a TORUS, where
        # a generic B-spline rail gave {BSPLINE: 1} and a volume 5.5e-05 % off. `IsCircle` is
        # False for an arc, so this needs its own branch rather than falling through.
        if crv.IsArc() and not crv.IsCircle():
            a = crv.TryGetArc()
            pl_, c_ = a.Plane, a.Center
            z, x = pl_.ZAxis, pl_.XAxis
            return {"ctype": "arc", "radius": float(a.Radius),
                    "center": [c_.X, c_.Y, c_.Z],
                    "normal": [z.X, z.Y, z.Z], "xaxis": [x.X, x.Y, x.Z],
                    "start": float(a.StartAngle), "end": float(a.EndAngle)}
    except Exception:  # noqa: BLE001
        pass
    try:
        pl = crv.TryGetPolyline()
        if pl is not None and len(pl) >= 2:
            return {"ctype": "polyline",
                    "points": [[pl[i].X, pl[i].Y, pl[i].Z] for i in range(len(pl))]}
    except Exception:  # noqa: BLE001
        pass
    if isinstance(crv, r3.PolyCurve):
        segs = _polycurve_segment_recipes(crv)
        if segs is not None:
            return segs[0] if len(segs) == 1 else {"ctype": "polycurve", "segments": segs}
    return _nurbs_curve_recipe(crv)


def _nurbs_curve_recipe(crv):
    """Serialize any curve as an exact rational NURBS recipe dict, or None."""
    try:
        nc = crv if isinstance(crv, r3.NurbsCurve) else crv.ToNurbsCurve()
        if nc is None:
            return None
        poles, weights = [], []
        for i in range(len(nc.Points)):
            cp = nc.Points[i]
            w = cp.W if nc.IsRational else 1.0
            if abs(w) < 1e-15:
                return None
            poles.append([cp.X / w, cp.Y / w, cp.Z / w])
            weights.append(w)
        return {"ctype": "nurbs", "degree": int(nc.Degree), "poles": poles,
                "weights": weights,
                "knots": [nc.Knots[i] for i in range(len(nc.Knots))],
                "periodic": bool(nc.IsPeriodic)}
    except Exception:  # noqa: BLE001
        return None


def _ordered_polycurve_leaves(crv):
    """Flatten nested PolyCurves and orient leaf segments head-to-tail."""
    leaves = []

    def walk(pc):
        for i in range(int(pc.SegmentCount)):
            seg = pc.SegmentCurve(i)
            if isinstance(seg, r3.PolyCurve):
                walk(seg)
            elif seg is not None:
                leaves.append(seg)
    try:
        walk(crv)
    except Exception:  # noqa: BLE001
        return None
    if not leaves:
        return None
    out, prev_end = [], None
    for seg in leaves:
        a, b = seg.PointAtStart, seg.PointAtEnd
        if prev_end is not None and prev_end.DistanceTo(a) > prev_end.DistanceTo(b):
            seg = seg.Duplicate()
            seg.Reverse()
            a, b = b, a
        out.append(seg)
        prev_end = b
    return out


def _polycurve_segment_recipes(crv):
    """Serialize a joined curve one segment at a time in head-to-tail order.

    Nested polycurves are flattened. Converting the whole curve to one NURBS can create
    internal C0 joints that OCCT handles poorly during extrusion, producing incorrect
    volume and folded display faces. Preserving one edge per segment retains the polycurve
    structure and produces an airtight result without folds. Returns ``None`` if any
    segment cannot be represented.
    """
    leaves = _ordered_polycurve_leaves(crv)
    if leaves is None:
        return None
    out = []
    for seg in leaves:
        d = curve_recipe(seg)
        if d is None:
            return None
        out.append(d)
    return out


def _serialize_polycurve_runs(runs, *, version=None):
    """Serialize grouped PolyCurve leaf runs, merging multi-segment runs into NURBS."""
    out = []
    for run in runs:
        if len(run) == 1:
            d = curve_recipe(run[0])
            if d is None:
                return None
            if version is not None:
                d = _version_extrusion_profiles(d, version=version)
            out.append(d)
        else:
            sub = r3.PolyCurve()
            for seg in run:
                sub.Append(seg)
            d = _nurbs_curve_recipe(sub)
            if d is None:
                return None
            if version is not None:
                d = _version_extrusion_profiles(d, version=version)
            out.append(d)
    return out[0] if len(out) == 1 else {"ctype": "polycurve", "segments": out}


def _revolve_profile_recipe(curve, *, split_at_tangents=False, angle_tolerance_rad=None,
                            axis=None):
    """Serialize a Revolve profile according to ``SplitAtTangents``.

    Tangent-join classification and merge-run decisions run in Rust
    (``native_revolve.plan_tangent_merges``). For ``SplitAtTangents=No``,
    tangent-joined runs are merged into a single exact rational NURBS curve so
    revolving produces one face across the tangent join; for
    ``SplitAtTangents=Yes``, every segment keeps its analytic type so tangent
    joins become joined edges between analytic surfaces. Non-tangent (kinked)
    joins always remain separate edges in both modes, and so does a join on the
    revolve ``axis`` (``(p1, p2)``): it is a pole, and OCCT refuses a face with
    a pole inside it (BH-0010).
    """
    import math
    try:
        from . import native_revolve
    except ImportError:  # loaded by file path (spike suites)
        import native_revolve

    tol = math.pi / 180.0 if angle_tolerance_rad is None else float(angle_tolerance_rad)
    if isinstance(curve, r3.PolyCurve):
        leaves = _ordered_polycurve_leaves(curve)
        if leaves is None:
            return None
        if len(leaves) == 1:
            d = curve_recipe(leaves[0])
            return _version_extrusion_profiles(d, version=2) if (split_at_tangents and d) else d
        join_tangents = []
        for idx in range(len(leaves) - 1):
            t0 = leaves[idx].TangentAtEnd
            t1 = leaves[idx + 1].TangentAtStart
            join_tangents.append(((t0.X, t0.Y, t0.Z), (t1.X, t1.Y, t1.Z)))
        merge_flags = native_revolve.plan_tangent_merges(
            join_tangents,
            angle_tolerance_rad=tol,
            split_at_tangents=bool(split_at_tangents),
        )
        if axis is not None and any(merge_flags):
            joins = [leaves[idx].PointAtEnd for idx in range(len(leaves) - 1)]
            merge_flags = native_revolve.clear_pole_merges(
                merge_flags, [(p.X, p.Y, p.Z) for p in joins], axis[0], axis[1])
        runs = [[leaves[0]]]
        for idx, merge in enumerate(merge_flags):
            if merge:
                runs[-1].append(leaves[idx + 1])
            else:
                runs.append([leaves[idx + 1]])
        return _serialize_polycurve_runs(runs, version=2 if split_at_tangents else None)
    d = curve_recipe(curve)
    if split_at_tangents and d is not None:
        return _version_extrusion_profiles(d, version=2)
    return d


def _extrusion_profile_recipe(curve, *, split_at_tangents=False, angle_tolerance_rad=None):
    """Serialize an extrusion profile according to ``SplitAtTangents`` (Issue #482).

    `rhino3dm` owns the PolyCurve leaf traversal and segment end tangents; Rust
    (`native_extrude_plan.plan_tangent_splits`) classifies joins and returns the
    split indices (`SplitAtTangents=Yes`: tangent joins + corners; `No`: corners
    only, keeping tangent joins merged as one exact rational NURBS span).
    """
    try:
        from . import native_extrude_plan
    except ImportError:  # loaded by file path (spike suites)
        import native_extrude_plan

    tol = math.pi / 180.0 if angle_tolerance_rad is None else float(angle_tolerance_rad)
    kink_ver = 2 if split_at_tangents else 1
    if isinstance(curve, r3.PolyCurve):
        leaves = _ordered_polycurve_leaves(curve)
        if leaves is None:
            return None
        if len(leaves) == 1:
            d = curve_recipe(leaves[0])
            return _version_extrusion_profiles(d, version=kink_ver) if d is not None else None
        is_closed = (
            bool(curve.IsClosed)
            and leaves[0].PointAtStart.DistanceTo(leaves[-1].PointAtEnd) <= 1e-6
        )
        join_pairs = (
            [(idx, (idx + 1) % len(leaves)) for idx in range(len(leaves))]
            if is_closed
            else [(idx, idx + 1) for idx in range(len(leaves) - 1)]
        )
        join_tangents = []
        for i0, i1 in join_pairs:
            t0 = leaves[i0].TangentAtEnd
            t1 = leaves[i1].TangentAtStart
            join_tangents.append(((t0.X, t0.Y, t0.Z), (t1.X, t1.Y, t1.Z)))
        split_indices = set(
            native_extrude_plan.plan_tangent_splits(
                join_tangents,
                angle_tolerance_rad=tol,
                split_at_tangents=bool(split_at_tangents),
            )
        )
        if is_closed and not split_indices:
            runs = [list(leaves)]
        else:
            if is_closed and (len(leaves) - 1) not in split_indices:
                shift = min(split_indices) + 1
                leaves = leaves[shift:] + leaves[:shift]
                split_indices = {(idx - shift) % len(leaves) for idx in split_indices}
            runs = [[leaves[0]]]
            for idx in range(len(leaves) - 1):
                if idx in split_indices:
                    runs.append([leaves[idx + 1]])
                else:
                    runs[-1].append(leaves[idx + 1])
        return _serialize_polycurve_runs(runs, version=kink_ver)
    d = curve_recipe(curve)
    return _version_extrusion_profiles(d, version=kink_ver) if d is not None else None


def _curve_from_recipe_dict(spec):
    """Reconstruct a `rhino3dm.Curve` from a serialized curve recipe dict, or None."""
    if not isinstance(spec, dict):
        return None
    ctype = spec.get("ctype")
    if ctype == "line":
        return r3.LineCurve(r3.Point3d(*spec["a"]), r3.Point3d(*spec["b"]))
    if ctype == "polyline":
        pts = spec.get("points") or []
        if len(pts) < 2:
            return None
        if len(pts) == 2:
            return r3.LineCurve(r3.Point3d(*pts[0]), r3.Point3d(*pts[1]))
        return r3.PolylineCurve([r3.Point3d(*p) for p in pts])
    if ctype == "arc":
        cx, cy, cz = (float(v) for v in spec["center"])
        nx, ny, nz = (float(v) for v in spec["normal"])
        xx, xy, xz = (float(v) for v in spec["xaxis"])
        yx, yy, yz = ny * xz - nz * xy, nz * xx - nx * xz, nx * xy - ny * xx
        rad = float(spec["radius"])
        t0, t1 = float(spec["start"]), float(spec["end"])
        tm = 0.5 * (t0 + t1)

        def _arc_pt(ang):
            ca, sa = math.cos(ang), math.sin(ang)
            return r3.Point3d(
                cx + rad * (ca * xx + sa * yx),
                cy + rad * (ca * xy + sa * yy),
                cz + rad * (ca * xz + sa * yz),
            )

        return r3.Arc(_arc_pt(t0), _arc_pt(tm), _arc_pt(t1)).ToNurbsCurve()
    if ctype == "nurbs":
        poles = spec["poles"]
        weights = spec.get("weights") or [1.0] * len(poles)
        knots = spec["knots"]
        degree = int(spec["degree"])
        rational = any(abs(float(w) - 1.0) > 1e-15 for w in weights)
        nc = r3.NurbsCurve(3, rational, degree + 1, len(poles))
        for idx, (pt, wt) in enumerate(zip(poles, weights)):
            w = float(wt)
            nc.Points[idx] = r3.Point4d(pt[0] * w, pt[1] * w, pt[2] * w, w)
        for idx, kv in enumerate(knots):
            nc.Knots[idx] = float(kv)
        return nc
    if ctype == "polycurve":
        pc = r3.PolyCurve()
        for seg in spec.get("segments") or ():
            sub = _curve_from_recipe_dict(seg)
            if sub is None:
                return None
            pc.Append(sub)
        return pc
    return None


def _has_nurbs_profile(node):
    """Return True when a recipe tree contains any serialized `nurbs` profile dict."""
    if isinstance(node, list):
        return any(_has_nurbs_profile(item) for item in node)
    if isinstance(node, dict):
        if node.get("ctype") == "nurbs":
            return True
        return any(_has_nurbs_profile(value) for value in node.values())
    return False


def _planar_face_split_at_tangents_recipe(base, *, split_at_tangents=False,
                                           angle_tolerance_rad=None):
    """Merge tangent-joined polycurve segments in `planar_face` loops when `SplitAtTangents=No`."""
    if split_at_tangents or not isinstance(base, dict) or base.get("kind") != "planar_face":
        return base, False
    loops = base.get("loops") or []
    new_loops = []
    changed = False
    for loop in loops:
        if len(loop) == 1 and isinstance(loop[0], dict) and loop[0].get("ctype") == "polycurve":
            segs = loop[0].get("segments") or []
        elif len(loop) > 1:
            segs = loop
        else:
            new_loops.append(loop)
            continue
        if len(segs) < 2:
            new_loops.append(loop)
            continue
        pc = r3.PolyCurve()
        ok = True
        for seg in segs:
            crv = _curve_from_recipe_dict(seg)
            if crv is None:
                ok = False
                break
            pc.Append(crv)
        if not ok or pc.SegmentCount < 2:
            new_loops.append(loop)
            continue
        merged = _extrusion_profile_recipe(
            pc, split_at_tangents=False, angle_tolerance_rad=angle_tolerance_rad
        )
        if merged is None:
            new_loops.append(loop)
            continue
        after_count = len(merged["segments"]) if merged.get("ctype") == "polycurve" else 1
        if after_count < len(segs):
            changed = True
            new_loops.append([merged])
        else:
            new_loops.append(loop)
    if not changed:
        return base, False
    return dict(base, loops=new_loops), True


def _version_extrusion_profiles(record, version=1):
    """Copy a NEW extrusion recipe tree with explicit kink/tangent split version.

    Version 1 splits G1 kinks; version 2 also splits tangent-continuous span
    joints (OURS: SplitAtTangents=Yes). Existing recipes/masters are never
    upgraded in place. This is serialization glue; exact discontinuity evaluation
    runs inside OCCT and split selection runs in Rust.
    """
    if isinstance(record, list):
        return [_version_extrusion_profiles(value, version=version) for value in record]
    if not isinstance(record, dict):
        return record
    out = {key: _version_extrusion_profiles(value, version=version)
           for key, value in record.items()}
    if out.get("ctype") == "nurbs":
        out["extrusion_kinks"] = int(version)
    return out


def make_extrusion(profile_curve, height):
    """Extrude a closed planar curve straight up by `height`.

    Records an OCCT recipe so subsequent Boolean operations remain analytic instead of
    falling back to a heavily faceted display-derived result.
    """
    normal = profile_normal(profile_curve)
    if normal is None or not profile_curve.IsClosed:
        raise ValueError("a closed planar extrusion profile is required")
    # MEASURED on saved Curve29: openNURBS ToBrep(True) gives 21 faces,
    # while G1-only splitting gives 9. Use ONE exact builder for the new
    # object and its versioned replay recipe, rather than divergent topology.
    return extrude_curve(profile_curve, float(height), direction=normal, solid=True)


def extrude_curve(curve, distance, direction=None, both=False, solid=True, draft_deg=None,
                  corners="Sharp", flip=False, split_at_tangents=False):
    """ExtrudeCrv with its options (BothSides, Solid, Direction, SplitAtTangents) and the tapered
    form (ExtrudeCrvTapered: DraftAngle, Corners, FlipAngle) -- EXACT, via OCCT, with an
    `extrusion` recipe carrying the options so it booleans and reloads.

    `direction` (a unit vector) defaults to the command behavior: the curve plane's
    normal for a planar curve, else the caller's CPlane Z (pass it). An OPEN curve, or
    Solid=No, gives a surface; a closed planar curve with Solid=Yes a capped solid.
    Raises ValueError by name."""
    occt = _occt()
    if occt is None:
        raise ValueError("extruding with options needs the OCCT kernel, which is not "
                         "installed")
    profile = _extrusion_profile_recipe(
        curve, split_at_tangents=bool(split_at_tangents))
    if profile is None:
        raise ValueError("the curve could not be carried to the kernel")
    if direction is None:
        direction = profile_normal(curve) if curve.IsClosed else None
        if direction is None:
            raise ValueError("a non-planar or open curve needs an extrusion direction")
    d = float(distance)
    if d == 0.0:
        raise ValueError("the extrusion distance must not be zero")
    vec = [direction[0] * d, direction[1] * d, direction[2] * d]
    recipe = {"kind": "extrusion",
              "profile": profile,
              "dir": vec, "both": bool(both), "solid": bool(solid)}
    if split_at_tangents:
        recipe["split_at_tangents"] = True
    if draft_deg not in (None, 0, 0.0):
        recipe.update(draft=float(draft_deg), corners=str(corners), flip=bool(flip))
    try:
        shape = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(str(e)) from e
    return occt_backed(shape, recipe)


def extrude_curve_to_point(curve, apex, solid=True):
    """ExtrudeCrvToPoint -- exact OCCT ruled extrusion of a curve to an apex point.

    Records a durable `extrude_to_point` recipe so the result booleans and reloads.
    An open curve, non-planar closed curve, or Solid=No produces an open surface;
    a closed planar curve with Solid=Yes caps only the profile (OURS: the apex is a
    vertex) into a closed solid. Raises ValueError by name when the apex lies in a
    planar profile's plane or OCCT is unavailable.
    """
    occt = _occt()
    if occt is None:
        raise ValueError("extruding to a point needs the OCCT kernel, which is not "
                         "installed")
    profile = curve_recipe(curve)
    if profile is None:
        raise ValueError("the curve could not be carried to the kernel")
    try:
        pt = [float(apex[0]), float(apex[1]), float(apex[2])]
    except (TypeError, ValueError, IndexError) as exc:
        raise ValueError("apex must be a 3D point") from exc
    if not all(math.isfinite(c) for c in pt):
        raise ValueError("apex coordinates must be finite")
    if curve.IsPlanar():
        normal = profile_normal(curve)
        if normal is not None:
            start = curve.PointAtStart
            dist = abs(
                (pt[0] - start.X) * normal[0]
                + (pt[1] - start.Y) * normal[1]
                + (pt[2] - start.Z) * normal[2]
            )
            if dist <= 1e-6:
                raise ValueError("apex lies in the profile curve's plane")
    recipe = {
        "kind": "extrude_to_point",
        "profile": profile,
        "apex": pt,
        "solid": bool(solid),
    }
    try:
        shape = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(str(e)) from e
    return occt_backed(shape, recipe)


def _exact_surface_operand(geom, occt):
    """Resolve an exact OCCT shape and durable recipe for a surface/solid operand."""
    k = _kernel()
    shape = planar_face_shape(geom)
    base = k.recipe_of(geom)
    if shape is not None:
        if not base:
            base = {"kind": "planar_face", "loops": occt.face_loops(shape)}
    else:
        shape = _occt_operand(geom)
        if (shape is None or not base) and isinstance(geom, r3.Brep) \
                and record_exact_recipe(geom):
            shape, base = k.master_of(geom), k.recipe_of(geom)
    return shape, base


def extrude_curve_to_boundary(curve, boundary_geom, direction=None, both=False, solid=True,
                              draft_deg=None, corners="Sharp", flip=False,
                              split_at_tangents=False):
    """ExtrudeCrv ToBoundary -- exact OCCT extrusion split by `boundary_geom`.

    Records a durable `extrude_to_boundary` recipe so the result booleans and reloads.
    """
    occt = _occt()
    if occt is None:
        raise ValueError("extruding to a boundary needs the OCCT kernel, which is not "
                         "installed")
    if both:
        raise ValueError("ToBoundary cannot be combined with BothSides")
    if draft_deg not in (None, 0, 0.0):
        raise ValueError("ToBoundary cannot be combined with DraftAngle yet")
    versioned_profile = _extrusion_profile_recipe(
        curve, split_at_tangents=bool(split_at_tangents))
    if versioned_profile is None:
        raise ValueError("the curve could not be carried to the kernel")
    if direction is None:
        direction = profile_normal(curve) if curve.IsClosed else None
        if direction is None:
            raise ValueError("a non-planar or open curve needs an extrusion direction")
    bnd_shape, bnd_recipe = _exact_surface_operand(boundary_geom, occt)
    if bnd_shape is None or not bnd_recipe:
        raise ValueError("the boundary object has no exact surface to extrude to")
    recipe = {
        "kind": "extrude_to_boundary",
        "source_kind": "curve",
        "source": versioned_profile,
        "boundary": bnd_recipe,
        "dir": [float(c) for c in direction],
        "both": False,
        "solid": bool(solid),
    }
    if split_at_tangents:
        recipe["split_at_tangents"] = True
    try:
        shape = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(str(e)) from e
    if solid and curve.IsClosed and profile_normal(curve) is not None \
            and not occt.is_airtight(shape):
        raise ValueError("ExtrudeCrv: the result is not a closed solid")
    return occt_backed(shape, recipe)


def make_revolve(profile_curve, axis_p1, axis_p2, start_deg=0.0, end_deg=360.0, *,
                 split_at_tangents=False, angle_tolerance_rad=None):
    """Revolve a curve about the axis through two points -- EXACT via OCCT, with a
    `revolve` recipe so it can be booleaned, edited part-by-part and reloaded.

    MEASURED (movability matrix): the old rhino3dm-only route produced a brep with no
    kernel shape at all, so a revolved object could not be moved, booleaned or exported
    exactly. `start_deg` rotates the profile first, so the sweep covers start..end.
    `split_at_tangents` controls whether tangent-continuous polycurve joins become
    joined edges (`True`, preserving analytic segment types) or merge into one exact
    rational NURBS surface (`False`, default).
    Falls back to the rhino3dm surface only when OCCT is not installed."""
    import math

    occt = _occt()
    axis_from = [float(v) for v in axis_p1]
    axis_to = [float(v) for v in axis_p2]
    direction = [b - a for a, b in zip(axis_from, axis_to)]
    if math.sqrt(sum(d * d for d in direction)) <= 1e-12:
        raise ValueError("Revolve: the two axis points coincide")
    if occt is None:
        axis = r3.Line(r3.Point3d(*axis_from), r3.Point3d(*axis_to))
        rev = r3.RevSurface.Create(
            profile_curve, axis, math.radians(start_deg), math.radians(end_deg))
        return r3.Brep.CreateFromRevSurface(rev, False, False)
    curve = profile_curve
    if start_deg:
        curve = profile_curve.Duplicate()
        curve.Transform(r3.Transform.Rotation(
            math.radians(start_deg), r3.Vector3d(*direction), r3.Point3d(*axis_from)))
    profile = _revolve_profile_recipe(
        curve,
        split_at_tangents=bool(split_at_tangents),
        angle_tolerance_rad=angle_tolerance_rad,
        axis=(tuple(axis_from), tuple(axis_to)),
    )
    if profile is None:
        raise ValueError("Revolve: the curve could not be carried to the kernel")
    recipe = {"kind": "revolve", "profile": profile, "origin": axis_from,
              "axis": direction, "angle": float(end_deg) - float(start_deg)}
    try:
        shape = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(f"Revolve: {e}") from e
    return occt_backed(shape, recipe)


def make_loft(curve_a, curve_b):
    """Ruled (straight) loft between two curves — the reference CAD application Loft MVP."""
    return r3.NurbsSurface.CreateRuledSurface(curve_a, curve_b)


# MEASURED (reference API, `LoftType`): Normal "uses chord-length parameterization in
# the loft direction"; Tight "uses square root of chord-length parameterization";
# Uniform "the object knot vectors will be uniform". Each is the interpolating skin
# with that parameterisation. `Smooth` is this project's older name for Normal.
_LOFT_SKIN_STYLES = {"normal": "Chord", "smooth": "Chord", "tight": "SqrtChrd",
                     "uniform": "Uniform"}
LOFT_STYLES = ("Normal", "Loose", "Tight", "Straight", "Uniform")


def loft_brep(sections, style="Straight", closed=False, align=True, *,
              start_point=None, end_point=None):
    """Loft a Brep through N section curves, optionally closed or tapered to points.

    Styles (the command behavior and the reference API's `LoftType`):
    * **Straight** -- a ruled (piecewise-linear in V) surface through all sections.
      Two open curve sections use `CreateRuledSurface` (exact); N>2, closed, or
      point-tapered lofts build a degree-1-in-V net.
    * **Loose** -- "the surface control points are created at the same locations as
      the control points of the original": the sections' control nets ARE the
      surface's V control rows (degree min(k-1, 3) in V, uniform knots, periodic
      in V when `closed=True`).
    * **Normal / Tight / Uniform** -- a smooth degree-3 skin that passes through every
      section, with chord-length, square-root-chord or uniform V parameters (and
      periodic cubic V-skinning with seam at section 0 when `closed=True`).
    * **Developable** is obsolete in the reference API and is refused by name.

    `closed=True` (`OURS:`) requires at least 3 section curves, closes back to the
    first section (seam at section 0 with a smooth periodic C2 seam for
    `Normal`/`Tight`/`Uniform`, a periodic C2 seam for `Loose`, and a C0 corner
    back to section 0 for `Straight`), and cannot be combined with
    `start_point`/`end_point`.

    `start_point` / `end_point` (`OURS:`) collapse the start and/or end V row to
    an exact apex pole (singular trim / degenerate edge in OCCT), requiring at
    least 1 curve section (all-point lofts are refused).

    Raises ValueError for invalid options, mixed open/closed curves, fewer than
    2 sections for ordinary open lofts, fewer than 3 curve sections for
    `closed=True`, fewer than 1 curve section for point-tapered lofts, or a
    non-buildable style.
    """
    st = (style or "").lower()
    if st not in ("straight", "loose") and st not in _LOFT_SKIN_STYLES:
        raise ValueError(
            f"loft style '{style}' not implemented; buildable styles are "
            f"{', '.join(LOFT_STYLES)} (Smooth is accepted as Normal)")

    curves = list(sections)
    section_inputs = []
    for idx, c in enumerate(curves):
        if c is None or not isinstance(c, r3.Curve) or not getattr(c, "IsValid", False):
            raise ValueError(f"loft section {idx + 1} is not a valid curve")
        dom = c.Domain
        nc = c.ToNurbsCurve() if hasattr(c, "ToNurbsCurve") else None
        nc_pts = list(nc.Points) if (nc is not None and getattr(nc, "Points", None) is not None) else None
        if nc_pts is not None and len(nc_pts) >= 2:
            pts = [(cp.X, cp.Y, cp.Z, getattr(cp, "W", 1.0)) for cp in nc_pts]
            homog = True
        else:
            pts = _samples(c, 17)
            homog = False
        section_inputs.append((bool(c.IsClosed), (dom.T0, dom.T1), pts, homog))

    native = _native_loft()
    plan = native.plan_loft(
        st,
        bool(closed),
        start_point,
        end_point,
        section_inputs,
    )

    if align and len(curves) > 1:
        curves = align_loft_sections(curves)

    sp = native._coerce_point(start_point, "start") if start_point is not None else None
    ep = native._coerce_point(end_point, "end") if end_point is not None else None

    if st == "straight" and not closed and sp is None and ep is None and len(curves) == 2:
        rs = r3.NurbsSurface.CreateRuledSurface(curves[0], curves[1])
        if rs is None:
            raise ValueError("CreateRuledSurface failed for the given sections")
        brep = r3.Brep.CreateFromSurface(rs)
        if brep is None:
            raise ValueError("Brep.CreateFromSurface failed")
        record_exact_recipe(brep)
        _refuse_invalid_loft_master(brep)
        return brep

    nurbs = _loft_compatible_sections(curves)
    if st in _LOFT_SKIN_STYLES:
        # INTERPOLATE across the sections, so the surface passes through every one
        # AND is smooth (degree 3) in V; see `_skin_surface_from_sections`.
        surf = _skin_surface_from_sections(
            nurbs,
            plan.degree_v,
            _LOFT_SKIN_STYLES[st],
            closed=bool(closed),
            row_tags=plan.row_tags,
            start_point=sp,
            end_point=ep,
        )
    else:
        surf = _loft_surface_from_net(
            nurbs,
            plan.degree_v,
            row_tags=plan.row_tags,
            knots_v=plan.knots_v,
            start_point=sp,
            end_point=ep,
        )
    if not surf.IsValid:
        raise ValueError("loft produced an invalid NURBS surface")
    brep = r3.Brep.CreateFromSurface(surf)
    if brep is None or not brep.IsValid:
        raise ValueError("Brep.CreateFromSurface failed on the lofted net")
    # every loft style is already an EXACT NURBS construction (ruled, control-point
    # net, interpolating skin), so its recipe is the RESULT's own faces -- an OCCT master
    # built from them bit-for-bit. OCCT's ThruSections approximates a skin, so
    # rebuilding through it would silently change the surface.
    ok = record_exact_recipe(brep)
    _refuse_invalid_loft_master(brep)
    occt = _occt()
    if (closed or sp is not None or ep is not None) and occt is not None and occt.available():
        master = _kernel().master_of(brep)
        if not ok or master is None or not occt.is_valid(master):
            raise ValueError(f"loft exact recipe failed: {last_occt_decline() or 'OCCT declined'}")
    return brep


def _refuse_invalid_loft_master(brep):
    """Refuse a loft whose exact master the kernel itself calls INVALID.

    MEASURED: a circle lying IN the plane of a closed circular rail, swept Roadlike, skins
    to a surface that covers the planar annulus twice; OCCT rightly recognises it as a PLANE
    and the bounded face fails `BRepCheck` (the rhino3dm B-Rep: 1 face, 2 seam edges). Registering it
    as the exact master shipped an unmanufacturable face as if it were geometry, so the
    binding is rolled back and the loft refused by name."""
    k = _kernel()
    master = k.master_of(brep)
    occt = _occt()
    if master is None or occt is None:
        return
    if occt.is_valid(master) and not _planar_face_encloses_nothing(brep):
        return
    k.discard_master_binding(k.master_key_of(brep), master)
    _decline("loft: the lofted surface is not a valid face (BRepCheck)")
    raise ValueError("loft refused: the lofted surface is not a valid face -- its sections "
                     "make it overlap or fold through itself; nothing was built")


def _planar_face_encloses_nothing(brep, samples=48, ratio=1e-3):
    """True when a single PLANAR face has (almost) zero NET area: it covers its region once
    in each orientation, so it bounds nothing that could be made.

    MEASURED: BRepCheck's verdict on the double-covered annulus of a Roadlike sweep with the
    section in the rail's plane flips with ~1e-6 changes in the sampled skin (the native
    station frames, #558), so it cannot be the only guard. That skin's signed/unsigned area
    ratio is 0.0, while an honest planar loft is 1.0 and a Uniform loft through unequally
    spaced sections -- which overshoots and folds back by design -- is 0.64; only the
    face that encloses nothing is refused. OURS: the 1e-3 ratio threshold and the cell-centre
    finite-difference grid. Curved faces are left to BRepCheck."""
    if len(brep.Faces) != 1:
        return False
    face = brep.Faces[0]
    if not face.IsPlanar(1e-9):
        return False
    du, dv = face.Domain(0), face.Domain(1)
    hu, hv = (du.T1 - du.T0) / samples, (dv.T1 - dv.T0) / samples

    def at(u, v):
        p = face.PointAt(u, v)
        return p.X, p.Y, p.Z

    ref, signed, gross = None, 0.0, 0.0
    for i in range(samples):
        for j in range(samples):
            u, v = du.T0 + hu * (i + 0.5), dv.T0 + hv * (j + 0.5)
            a0, a1, b0, b1 = at(u + hu / 2, v), at(u - hu / 2, v), at(u, v + hv / 2), at(u, v - hv / 2)
            a = (a0[0] - a1[0], a0[1] - a1[1], a0[2] - a1[2])
            b = (b0[0] - b1[0], b0[1] - b1[1], b0[2] - b1[2])
            c = (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])
            m = math.sqrt(c[0] * c[0] + c[1] * c[1] + c[2] * c[2])
            if m == 0.0:
                continue
            if ref is None:
                ref = (c[0] / m, c[1] / m, c[2] / m)
            signed += c[0] * ref[0] + c[1] * ref[1] + c[2] * ref[2]
            gross += m
    return gross > 0.0 and abs(signed) < ratio * gross

def make_srf_pt(points):
    """SrfPt -- a surface from three or four corner points (the command behavior:
    "Pick the fourth corner. Or press Enter to create a triangular surface.").

    Four corners: the exact bilinear NURBS patch (degree 1 x 1, the corners are its four
    control points), planar or not. Three corners: the exact planar triangle (OURS: the
    reference collapses one edge of a bilinear patch; a planar trimmed triangle is the
    same point set without a singular edge). Both carry an exact recipe."""
    pts = [tuple(float(c) for c in p) for p in points]
    tolerance = 1e-9
    code, (i, j) = _native_surface().corner_problem(pts, tolerance)
    if code == 1:
        raise ValueError(f"SrfPt needs 3 or 4 corner points (got {len(pts)})")
    if code == 2:
        raise ValueError(f"corners {i} and {j} coincide")
    if code == 3:
        raise ValueError("the first three corners are in a line")
    if len(pts) == 3:
        loop = r3.PolylineCurve([r3.Point3d(*p) for p in pts + [pts[0]]])
        return make_planar_srf([loop])[0]
    surf = r3.NurbsSurface.Create(3, False, 2, 2, 2, 2)
    surf.KnotsU[0], surf.KnotsU[1] = 0.0, 1.0
    surf.KnotsV[0], surf.KnotsV[1] = 0.0, 1.0
    # Corners are picked round the boundary: 1 -> 2 -> 3 -> 4.
    surf.Points[0, 0] = r3.Point4d(*pts[0], 1.0)
    surf.Points[1, 0] = r3.Point4d(*pts[1], 1.0)
    surf.Points[1, 1] = r3.Point4d(*pts[2], 1.0)
    surf.Points[0, 1] = r3.Point4d(*pts[3], 1.0)
    brep = r3.Brep.CreateFromSurface(surf)
    if brep is None or not record_exact_recipe(brep):
        raise ValueError("the corner surface could not be built exactly")
    return brep


def _native_surface():
    try:
        from . import native_surface
    except ImportError:  # direct-file loading outside the package
        import native_surface
    return native_surface


def _samples(curve, count=64):
    d = curve.Domain
    closed = bool(curve.IsClosed)
    span = count if closed else count - 1
    out = []
    for k in range(count):
        p = curve.PointAt(d.T0 + (d.T1 - d.T0) * k / span)
        out.append((p.X, p.Y, p.Z))
    return out


def align_loft_sections(sections):
    """Copies of `sections` oriented consistently for lofting (the reference
    "Automatic" alignment). Each curve is compared with the one before it:

    * open curves are reversed when their start lies nearer the previous curve's END
      than its start ("Select open curves near the same ends");
    * closed curves are reversed when they wind against the previous one, and their
      seam is moved to the knot nearest the previous seam ("adjust the curve seams").

    The decisions run in Rust (`native/pure_core/src/surface.rs`) on samples of the
    exact curves; there is no Python route. Only orientation
    and the seam position change, so every curve keeps its exact shape. The first curve
    is never changed."""
    native = _native_surface()
    out = []
    for index, curve in enumerate(sections):
        copy = curve.Duplicate()
        if index:
            prev = out[-1]
            closed = bool(copy.IsClosed and prev.IsClosed)
            if closed or (not copy.IsClosed and not prev.IsClosed):
                a, b = _samples(prev), _samples(copy)
                if native.should_reverse(a, b, closed):
                    copy.Reverse()
            if closed:
                # OURS (the reference offers SnapToKnots=Yes): the seam moves only to a
                # knot. That keeps the control structure, so a rational circle keeps its
                # weight pattern and can still be skinned with its neighbours.
                seam = prev.PointAtStart
                d = copy.Domain
                knots = sorted({round(v, 12) for v in copy.ToNurbsCurve().Knots.ToList()
                                if d.T0 - 1e-12 <= v < d.T1 - 1e-12}) or [d.T0]
                candidates = [(p.X, p.Y, p.Z) for p in (copy.PointAt(t) for t in knots)]
                target = (seam.X, seam.Y, seam.Z)
                best = native.nearest_index(target, candidates)
                if abs(knots[best] - d.T0) > 1e-12:
                    copy.ChangeClosedCurveSeam(knots[best])
        out.append(copy)
    return out


def _loft_compatible_sections(sections):
    """NurbsCurve copies of `sections` made COMPATIBLE: reparametrized to [0,1],
    degree-elevated to the common max, and knot-merged so all share one knot vector
    and CV count. (`Curve.Domain` setter, `IncreaseDegree`, `Knots.InsertKnot` all
    present in rhino3dm 8.35.)"""
    nurbs = []
    for c in sections:
        nc = c if isinstance(c, r3.NurbsCurve) else c.ToNurbsCurve()
        nc = nc.Duplicate()
        nc.Domain = r3.Interval(0.0, 1.0)
        nurbs.append(nc)
    max_deg = max(nc.Degree for nc in nurbs)
    for nc in nurbs:
        if nc.Degree < max_deg:
            nc.IncreaseDegree(max_deg)

    def interior_mults(nc):
        d = nc.Domain
        m = {}
        for v in nc.Knots.ToList():
            if d.T0 + 1e-9 < v < d.T1 - 1e-9:
                key = round(v, 9)
                m[key] = m.get(key, 0) + 1
        return m

    target = {}
    for nc in nurbs:
        for v, mu in interior_mults(nc).items():
            target[v] = max(target.get(v, 0), mu)
    for nc in nurbs:
        cur = interior_mults(nc)
        for v, mu in target.items():
            add = mu - cur.get(v, 0)
            if add > 0:
                nc.Knots.InsertKnot(v, add)
    return nurbs


def _clamped_uniform_knots(n, degree):
    """openNURBS clamped-uniform knot vector for `n` CVs of `degree` (length
    n+degree-1: `degree` zeros, interior 1..n-degree-1, `degree` copies of n-degree)."""
    knots = [0.0] * degree
    knots += [float(i) for i in range(1, n - degree)]
    knots += [float(n - degree)] * degree
    return knots


def _loft_surface_from_net(nurbs, degree_v, *, row_tags=None, knots_v=None,
                           start_point=None, end_point=None):
    """Build a NurbsSurface whose V control rows follow `row_tags` (default 0..k-1)."""
    tags = tuple(range(len(nurbs))) if row_tags is None else tuple(row_tags)
    k = len(tags)
    if knots_v is None:
        degree_v = max(1, min(degree_v, k - 1))
        knots_v = _clamped_uniform_knots(k, degree_v)
    cv_u = len(list(nurbs[0].Points))
    degree_u = nurbs[0].Degree
    rational = any(bool(nc.IsRational) for nc in nurbs)
    surf = r3.NurbsSurface.Create(3, rational, degree_u + 1, degree_v + 1, cv_u, k)
    u_knots = list(nurbs[0].Knots.ToList())
    for i, val in enumerate(u_knots):
        surf.KnotsU[i] = val
    for j, val in enumerate(knots_v):
        surf.KnotsV[j] = float(val)
    curve_pts = [list(nc.Points) for nc in nurbs]
    for j, tag in enumerate(tags):
        if tag >= 0:
            pts = curve_pts[tag]
            for i in range(cv_u):
                cp = pts[i]                       # NurbsCurve Point4d: X/Y/Z already WEIGHTED
                w = getattr(cp, "W", 1.0) or 1.0
                surf.Points[i, j] = r3.Point4d(cp.X, cp.Y, cp.Z, w)
        else:
            px, py, pz = start_point if tag == -1 else end_point
            ref_pts = curve_pts[0] if tag == -1 else curve_pts[-1]
            for i in range(cv_u):
                w = getattr(ref_pts[i], "W", 1.0) or 1.0
                surf.Points[i, j] = r3.Point4d(px * w, py * w, pz * w, w)
    return surf


def _interpolate():
    try:
        from . import interpolate
    except ImportError:  # support direct-file loading outside the package
        import interpolate
    return interpolate


def _native_loft():
    try:
        from . import native_loft
    except ImportError:  # support direct-file loading outside the package
        import importlib.util
        from pathlib import Path
        import sys
        _name = "narwhal3d.native_loft"
        native_loft = sys.modules.get(_name)
        if native_loft is None:
            _spec = importlib.util.spec_from_file_location(
                _name, Path(__file__).with_name("native_loft.py"))
            native_loft = importlib.util.module_from_spec(_spec)
            sys.modules[_name] = native_loft
            _spec.loader.exec_module(native_loft)
    return native_loft


def _skin_surface_from_sections(nurbs, degree_v=3, style=None, *, closed=False,
                                row_tags=None, start_point=None, end_point=None):
    """A SMOOTH surface that PASSES THROUGH every section.

    The difference from:func:`_loft_surface_from_net` is the whole point: that one puts
    the sections' control points AT the surface's control points, so for degree_v > 1 the
    surface does NOT pass through the sections (that is the reference CAD application's `Loose`). This one
    INTERPOLATES across V, so the surface contains every section exactly AND is degree 3
    in the sweep direction.

    WHY IT EXISTS. A degree-1 V loft along a curved rail produces a fan of flat strips
    rather than a smooth swept surface. Interpolating the sampled stations in V preserves
    the sections while providing the required sweep-direction smoothness.

    WEIGHTS. rhino3dm stores a `Point4d` control point with X/Y/Z **already multiplied by
    W** (both for curves and for surfaces -- the sibling builder above relies on the same
    fact). Interpolation is a linear operation on EUCLIDEAN points, so each pole is
    divided by its weight on the way in and re-multiplied on the way out. Skipping that
    step silently shrinks every rational section.

    All sections must share a weight pattern, which is automatic for a sweep (the section
    is moved rigidly, so its weights travel with it). Differing weights are REFUSED by
    name rather than averaged into a shape nobody asked for.
    """
    interp = _interpolate()
    cv_u = len(list(nurbs[0].Points))
    degree_u = nurbs[0].Degree
    rational = any(bool(nc.IsRational) for nc in nurbs)

    curve_rows = []          # curve_rows[j][i] = euclidean control point i of curve j
    weights = None
    for nc in nurbs:
        pts = list(nc.Points)
        euclid, ws = [], []
        for i in range(cv_u):
            cp = pts[i]
            w = getattr(cp, "W", 1.0) or 1.0
            euclid.append((cp.X / w, cp.Y / w, cp.Z / w))
            ws.append(w)
        if weights is None:
            weights = ws
        elif any(abs(a - b) > 1e-9 for a, b in zip(weights, ws)):
            raise ValueError(
                "skinned loft: the sections have different control-point WEIGHTS, so a "
                "single rational surface cannot pass through all of them; this is not "
                "implemented (a sweep's sections always share weights)")
        curve_rows.append(euclid)

    if closed:
        net, v_knots_full, degree_v = _native_loft().closed_skin_control_net(
            curve_rows, style or interp.DEFAULT_KNOT_STYLE)
        cv_v = len(curve_rows) + 3
    else:
        tags = tuple(range(len(curve_rows))) if row_tags is None else tuple(row_tags)
        rows = []
        for tag in tags:
            if tag >= 0:
                rows.append(curve_rows[tag])
            elif tag == -1:
                rows.append([tuple(start_point)] * cv_u)
            else:
                rows.append([tuple(end_point)] * cv_u)
        net, v_knots_full, degree_v = interp.skin_control_net(
            rows, degree_v, style or interp.DEFAULT_KNOT_STYLE)
        cv_v = len(rows)

    surf = r3.NurbsSurface.Create(3, rational, degree_u + 1, degree_v + 1, cv_u, cv_v)
    for i, val in enumerate(list(nurbs[0].Knots.ToList())):
        surf.KnotsU[i] = val
    # rhino3dm's knot array omits the first and last of the full vector
    interior = v_knots_full[1:-1]
    if len(interior) != len(surf.KnotsV):
        raise ValueError(
            f"skinned loft: built {len(interior)} V knots but rhino3dm wants "
            f"{len(surf.KnotsV)} for {cv_v} rows at degree {degree_v}")
    for j, val in enumerate(interior):
        surf.KnotsV[j] = float(val)
    for i in range(cv_u):
        w = weights[i]
        for j in range(cv_v):
            ex, ey, ez = net[i][j]
            surf.Points[i, j] = r3.Point4d(ex * w, ey * w, ez * w, w)
    return surf


# ---------------------------------------------------------------------------
# Welded mesh input for the MESH-ONLY paths (planar Cap of an untracked brep, edge picking)
#
# Solid booleans no longer use this: they are exact (OCCT via native replay) or refused by
# name -- see `boolean_brep`. What remains here is the welded tessellation those mesh-only
# callers need. Two verified gotchas when feeding Blender's mesh operators:
#   1. Duplicate vertices make CreateFromMesh hard-crash under Blender, so inputs and
#      outputs must be welded first (Blender 5.x: merge_by_dist).
#   2. Consistent outward normals require welding BEFORE recalculating normals, or
#      some faces are left pointing inward with no error.
# ---------------------------------------------------------------------------

BOOLEAN_NU = 32  # fallback grid density for `_welded_brep_mesh` (see note above)


def _weld(bm, dist: float = 1e-6):
    """Weld coincident verts. Blender 5.x renamed remove_doubles -> merge_by_dist."""
    if isinstance(bm, DisplayMeshSpec):
        bm.step(OP_WELD, weld_distance=float(dist))   # the runtime's remove_doubles
        return
    import bmesh

    if hasattr(bmesh.ops, "merge_by_dist"):
        bmesh.ops.merge_by_dist(bm, verts=bm.verts, dist=dist)
    else:  # older Blender
        bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=dist)


def _welded_brep_mesh(geom, nu: int = BOOLEAN_NU):
    """Tessellate a brep to a welded, outward-normalled bmesh (mesh-only Cap input).

    ADAPTIVE + ear-clipped planar faces: a PLANAR face is triangulated inside
    its boundary (`tessellate.ear_clip`) with NO interior grid, and a CURVED face gets
    an adaptive grid sized to the chord tolerance -- the SAME path the display
    (`geometry_to_bmesh`) uses. This replaces a blanket `BOOLEAN_NU x BOOLEAN_NU` grid
    that turned a 6-face box into thousands of triangles. The adaptive route keeps a
    box union compact, samples curved operands densely enough to remain round, and produces
    watertight solver input. ``nu`` remains for signature compatibility and as the
    grid density the adaptive path still falls back to for a face it cannot ear-clip.
    """
    with building_bmesh():
        bm = brep_to_bmesh(geom, nu, nu, trim_planar=True, adaptive=True)
    _weld(bm)  # weld FIRST so the recalc below sees manifold topology
    import bmesh

    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    return bm


class ProxyBuildError(RuntimeError):
    """The analytic result was fine but its DISPLAY mesh could not be built.

    A separate type from `ValueError` on purpose. `boolean_occt` re-raises `ValueError`,
    because that is how a NAMED user-facing refusal reaches the command line (e.g. "the
    result is 2 separate solids"). An internal display failure must instead DECLINE, so the
    mesh route still produces something the user can see. Conflating the two made a proxy
    failure abort the whole boolean -- the first boolean-of-a-boolean raised
    "could not build a display proxy" straight out of the command.
    """


def _kernel():
    try:
        from . import kernel
    except ImportError:  # support direct-file loading outside the package
        import kernel
    return kernel


def _occt():
    """The OCCT backend module, or None when the kernel is not installed."""
    try:
        try:
            from .kernel import occt_backend
        except ImportError:
            from kernel import occt_backend
    except Exception:  # noqa: BLE001
        return None
    return occt_backend


def _native_geometry():
    """The thin Rust geometry ABI boundary, or None outside the installed package."""
    try:
        try:
            from . import native_geometry
        except ImportError:
            import native_geometry
    except Exception:  # noqa: BLE001
        return None
    return native_geometry
    return occt_backend if occt_backend.available() else None


def _xform_matrix(xf):
    """A row-major 16-float list from an `r3.Transform`, in DOUBLE precision.

    Read off the `M00..M33` accessors rather than `ToFloatArray`, which is to be
    single precision -- a float32 transform would put the OCCT master a few microns from
    the rhino3dm solid, and microns are exactly what this project cannot afford to lose.
    """
    return [getattr(xf, f"M{r}{c}") for r in range(4) for c in range(4)]


def _plane_xform(center, plane):
    """The transform `to_plane` would apply -- captured so a recipe can reproduce it."""
    if plane is None:
        return r3.Transform.Translation(float(center[0]), float(center[1]),
                                        float(center[2]))
    return r3.Transform.PlaneToPlane(_world_xy_at_origin(), _r3_plane(center, plane))


def _record(geom, kind, xf, **params):
    """Tag `geom` ANALYTIC and record the recipe that rebuilds it in OCCT."""
    k = _kernel()
    k.tag(geom, k.ANALYTIC)
    recipe = dict(params)
    recipe["kind"] = kind
    recipe["xform"] = _xform_matrix(xf)
    k.record_recipe(geom, recipe)
    return geom


def _occt_operand(geom):
    """The OCCT shape for `geom`: its registered master, or rebuilt from its recipe.

    Returns None when neither is available, which is how an OCCT boolean declines rather
    than guessing. The MASTER is preferred so booleans COMPOSE -- the result of a boolean
    has no primitive recipe, only a master, and that is precisely the case a recipe-only
    scheme would lose.
    """
    return _occt_operand_or_reason(geom)[0]


def _occt_operand_or_reason(geom):
    """``(shape, None)`` for an exact operand, else ``(None, why)`` naming what is missing.

    The reason distinguishes "nothing exact to work from" (no master, no recipe) from "a
    recipe exists but native replay refused it", because the user's remedy differs.
    """
    occt = _occt()
    if occt is None:
        return None, "the analytic kernel is unavailable"
    k = _kernel()
    master = k.master_of(geom)
    if master is not None:
        return master, None
    recipe = k.recipe_of(geom)
    if not recipe:
        return None, "has no exact master or recipe"
    try:
        return occt.from_recipe(recipe), None
    except Exception as e:  # noqa: BLE001
        return None, f"has a recipe that could not be rebuilt exactly ({type(e).__name__}: {e})"


def curve_from_recipe(d):
    """An `r3.NurbsCurve` from a serialized curve dict (the inverse of `curve_recipe`).

    THE CONVENTION, and it runs the opposite way to `curve_recipe`: the serialized poles are
    EUCLIDEAN (that is how OCCT stores them), while rhino3dm's `Point4d` wants them
    **PREMULTIPLIED by W**. So this MULTIPLIES where `curve_recipe` divided. Getting it backwards would shrink every rational curve by its
    weight and nothing would raise -- the same silent class of bug as the 15 %-too-small
    surface.

    also the TYPED forms `occt_backend.face_loops` now emits -- ``line`` and
    ``arc`` (a full circle is an arc of 2pi, its seam at the start angle) -- each rebuilt
    EXACTLY (an arc is the rational quadratic, not a fit).
    """
    ctype = d.get("ctype", "nurbs")
    if ctype == "polycurve":            # a joined curve, segment by segment
        pc = r3.PolyCurve()
        for s in d["segments"]:
            pc.Append(curve_from_recipe(s))
        return pc
    if ctype == "line":
        return r3.LineCurve(r3.Point3d(*d["a"]), r3.Point3d(*d["b"])).ToNurbsCurve()
    if ctype == "polyline":
        return r3.PolylineCurve([r3.Point3d(*p) for p in d["points"]]).ToNurbsCurve()
    if ctype in ("arc", "circle"):
        import math as _m
        import types as _t

        c, n, r = d["center"], d["normal"], float(d["radius"])
        x = d.get("xaxis") or _any_perpendicular(n)
        y = [n[1] * x[2] - n[2] * x[1], n[2] * x[0] - n[0] * x[2], n[0] * x[1] - n[1] * x[0]]
        t0, t1 = float(d.get("start", 0.0)), float(d.get("end", 2 * _m.pi))

        def at(t):
            return tuple(c[i] + r * (_m.cos(t) * x[i] + _m.sin(t) * y[i]) for i in range(3))
        if ctype == "circle" or abs((t1 - t0) - 2 * _m.pi) < 1e-9:
            xs = [_m.cos(t0) * x[i] + _m.sin(t0) * y[i] for i in range(3)]
            ys = [n[1] * xs[2] - n[2] * xs[1], n[2] * xs[0] - n[0] * xs[2],
                  n[0] * xs[1] - n[1] * xs[0]]
            return make_circle(tuple(c), r, _t.SimpleNamespace(xaxis=tuple(xs),
                                                                yaxis=tuple(ys)))
        return r3.NurbsCurve.CreateFromArc(r3.Arc(r3.Point3d(*at(t0)),
                                                  r3.Point3d(*at((t0 + t1) / 2)),
                                                  r3.Point3d(*at(t1))))
    poles = d["poles"]
    weights = d.get("weights") or [1.0] * len(poles)
    degree = int(d["degree"])
    rational = any(abs(w - 1.0) > 1e-12 for w in weights)
    curve = r3.NurbsCurve(3, rational, degree + 1, len(poles))
    for i, (q, w) in enumerate(zip(poles, weights)):
        curve.Points[i] = r3.Point4d(q[0] * w, q[1] * w, q[2] * w, w)
    knots = d["knots"]
    if len(knots) != len(curve.Knots):
        raise ValueError(
            f"curve_from_recipe: {len(knots)} knots but rhino3dm wants "
            f"{len(curve.Knots)} for {len(poles)} poles at degree {degree}")
    for i, kv in enumerate(knots):
        curve.Knots[i] = float(kv)
    if not curve.IsValid:
        raise ValueError("curve_from_recipe produced an invalid curve")
    return curve


def _any_perpendicular(n):
    a = (1.0, 0.0, 0.0) if abs(n[0]) < 0.9 else (0.0, 1.0, 0.0)
    v = [n[1] * a[2] - n[2] * a[1], n[2] * a[0] - n[0] * a[2], n[0] * a[1] - n[1] * a[0]]
    m = sum(t * t for t in v) ** 0.5
    return [t / m for t in v]


def visible_outline_curves(geoms, normal, xaxis):
    """per geometry, the `r3.NurbsCurve`s a parallel view of it SHOWS -- visible
    edges, tangent edges and silhouette outlines, hidden lines removed, every geometry
    hiding the others -- or None for one with no exact OCCT shape (master or recipe).
    See `occt_backend.visible_outlines`. Returns None for all when OCCT is missing."""
    occt = _occt()
    if occt is None:
        return [None] * len(geoms)
    shapes = [_occt_operand(g) for g in geoms]
    present = [s for s in shapes if s is not None]
    if not present:
        return [None] * len(geoms)
    per = iter(occt.visible_outlines(present, normal, xaxis))
    out = []
    for s in shapes:
        out.append(None if s is None else [curve_from_recipe(d) for d in next(per)])
    return out


def extract_wireframe(geom):
    """Return the analytic edge curves of a solid and their source.

    ``source`` is ``"master"`` for OCCT analytic edges or ``"brep"`` for rhino3dm brep
    edges. A master-backed union therefore yields its real arcs and lines rather than
    hundreds of display-triangle edges.
    """
    k = _kernel()
    master = k.master_of(geom)
    occt = _occt()
    if master is not None and occt is not None:
        out = []
        for d in occt.edge_curves(master):
            try:
                out.append(curve_from_recipe(d))
            except Exception:  # noqa: BLE001
                continue
        return out, "master"
    # No master: fall back to the brep's own `Brep.Edges`, which works for a primitive
    # even without a kernel.
    out = []
    edges = getattr(geom, "Edges", None)
    if edges is not None:
        for i in range(len(edges)):
            try:
                ec = edges[i].ToNurbsCurve()
                if ec is not None:
                    out.append(ec)
            except Exception:  # noqa: BLE001
                continue
    return out, "brep"


def explode_brep(geom):
    """Split a polysurface into its SURFACES -- the reference CAD application's `Explode`.

    (the command behavior, results table): *"Polysurface -- Surfaces."* Returns
    ``(pieces, source)`` with `source` ``"master"`` or ``"brep"``, or None when there is
    nothing to explode (fewer than two faces -- a single surface is not a polysurface).

    TWO ROUTES, chosen by what the GEOMETRY is, never by what is convenient:

    * **A master-backed solid** (boolean, fillet, pipe, cap) explodes from its MASTER. Its
      document object is a triangulated display proxy, so duplicating the PROXY's faces would
      hand back hundreds of triangles and call them surfaces -- the mistake the master/proxy
      split keeps inviting. Each OCCT face becomes its own master + proxy, with a `face`
      recipe naming its parent, so a piece survives save/reload and moves correctly.
    * **A plain multi-face brep** (box, cylinder, extrusion...) explodes NATIVELY with
      `BrepFace.DuplicateFace(False)`. a cylinder's caps come back as real TRIMMED
      faces -- every edge point at the radius, not at the 2*sqrt(2)*r a square plane would
      reach -- and they survive a.3dm round-trip. No kernel is involved, so this route works
      without OCCT at all.

    rhino3dm cannot construct a new trimmed face, but that does not block these routes. The
    master route builds through OCCT, while the native route duplicates an existing face
    rather than constructing one.
    """
    k = _kernel()
    occt = _occt()
    master = k.master_of(geom)
    if master is None and occt is not None and k.recipe_of(geom):
        # A PRIMITIVE (recipe, no master): explode the shape its recipe rebuilds, exactly
        # as `_subobject_source` does, so every face keeps a master + `face` recipe.
        # Duplicating the proxy's faces left them with no provenance at all (BH-0020).
        master = _occt_operand(geom)
    if master is not None and occt is not None:
        faces = occt.unique_faces(master)
        if len(faces) < 2:
            return None
        parent = k.recipe_of(geom)
        out = []
        for index, face in enumerate(faces, start=1):
            proxy = _proxy_from_occt(face)
            k.register_master(proxy, face)
            if parent:
                k.record_recipe(proxy, {"kind": "face", "index": index, "a": parent})
            out.append(proxy)
        return out, "master"
    faces = getattr(geom, "Faces", None)
    if faces is None:
        return None
    try:
        count = len(faces)
    except Exception:  # noqa: BLE001
        return None
    if count < 2:
        return None
    out = []
    for i in range(count):
        piece = faces[i].DuplicateFace(False)
        if piece is not None:
            register_exact_output(piece)
            out.append(piece)
    return (out, "brep") if len(out) >= 2 else None


# --------------------------------------------------------------------------
# sub-object PARTS (faces / edges / vertices) for Ctrl+Shift picking
# --------------------------------------------------------------------------

class SubObjectError(ValueError):
    """A sub-object that does not exist (bad kind, id out of range), refused by name."""


SUBOBJECT_KINDS = ("face", "edge", "vertex")


def subobject_source_fingerprint(geom, *, source=None):
    """Value identity without replaying or validating exact geometry.

    A previously extracted source may certify which representation is authoritative:
    a recipe's proxy is NOT its topology, nor is a master's display proxy. Compare
    that actual recipe/master value, not expensive irrelevant proxy serialization.
    Unknown and native-BRep sources retain full SDK serialization. Host/SDK glue;
    None declines reuse, and master keys alone never certify mutable native shapes.
    """
    if not isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface)):
        return None
    try:
        kernel = _kernel()
        master = kernel.master_of(geom)
        if source == "recipe" and master is None and _occt() is not None:
            recipe = geom.GetUserString(kernel.RECIPE_KEY)
            if recipe:
                return ("recipe", recipe)
        document = None if source == "master" and master is not None else curve_fingerprint(geom)
        if document is None and not (source == "master" and master is not None):
            return None
        if master is None:
            return ("document", document)
        token = _master_value_token(kernel.master_key_of(geom), master)
        if token is None:
            return None
        return ("master", document, type(master).__name__, token)
    except Exception:  # noqa: BLE001 -- an uncheckable source is never a cache hit
        return None


def _master_value_token(key, master):
    """A cheap value identity for a registered OCCT master: its registry key, the
    native shape hash (OCCT's own: shared topology TShape + location), its orientation and
    its placement.

    This replaces serialising the whole shape (`shape_to_bytes`) on every pick and every
    Gumball redraw -- MEASURED as the largest per-frame cost on a 238-object document.
    Every supported change of a master yields a different token: producers and
    `transform_geometry` register a NEW shape (new key, new TShape), and an in-place
    `Move`/`Location`/`Reverse` on the registered shape changes its placement or
    orientation. Display/pick only: the exact master itself is never touched.
    """
    try:
        trsf = master.Location().Transformation()
        placement = tuple(trsf.Value(r, c) for r in (1, 2, 3) for c in (1, 2, 3, 4))
        return (key, hash(master), int(master.Orientation()), placement)
    except Exception:  # noqa: BLE001 -- uncheckable: never a cache hit
        return None


#: Exact shapes replayed from a recipe for sub-object PICKING only, keyed by the recipe's
#: stored JSON (a content key: an equal recipe replays to an equal shape, so an entry can
#: never be stale). Bounded LRU; consulted only by `subobject_parts_moved`.
_SUBOBJECT_REPLAYS = {}
_SUBOBJECT_REPLAYS_MAX = 16


#: Exact BinTools bytes of recipe replays PREPARED in the background after an Open, keyed
#: by the recipe's stored JSON (content key: never stale). `_subobject_source` decodes one
#: instead of replaying on the interaction path. Cleared by every new preparation.
_PREPARED_REPLAYS = {}
_PREPARE_STATE = {"generation": 0, "thread": None}


def prepare_subobject_replays(objects):
    """Replay every recipe-only solid among `objects` (geometries) in a background thread,
    so the first sub-object pick after an Open never waits for a construction replay
    (MEASURED: ~4 s for one 238-object document, ~2 s of it one validated prism).

    The thread only moves bytes: it calls the native replay (a ctypes call that releases
    the GIL and builds its own independent OCCT shapes) and stores the exact BinTools
    result. It shares no shape with the main thread, but the native library links the SAME
    OCCT libraries as OCP, so OCCT's process-wide state is shared with it. Nothing is registered, decoded or attached to the document here; a later pick
    decodes the bytes on the main thread exactly as `from_recipe` would. A replay the
    native side refuses in-process (supervised Cap trees) is skipped and still replays on
    demand. Returns the number of recipes queued. Orchestration only (Python owns threads).
    """
    import json
    import threading

    k = _kernel()
    _PREPARED_REPLAYS.clear()
    _PREPARE_STATE["generation"] += 1
    generation = _PREPARE_STATE["generation"]
    if _occt() is None:
        return 0
    pending = []
    for geom in objects:
        if not isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface)):
            continue
        try:
            if k.master_of(geom) is not None:
                continue
            raw = geom.GetUserString(k.RECIPE_KEY)
        except Exception:  # noqa: BLE001
            continue
        if raw and raw not in pending:
            pending.append(raw)
    if not pending:
        return 0
    try:
        from . import native_geometry
    except ImportError:  # direct-file loading outside the package
        import native_geometry

    def run():
        for raw in pending:
            if _PREPARE_STATE["generation"] != generation:
                return                       # a newer document replaced this one
            try:
                payload = json.dumps(json.loads(k.expanded_recipe_json(raw)), allow_nan=False)
                result = native_geometry.replay_recipe(payload)
            except Exception:  # noqa: BLE001 -- the pick replays on demand instead
                continue
            if result.ok and _PREPARE_STATE["generation"] == generation:
                _PREPARED_REPLAYS[raw] = result.data

    thread = threading.Thread(target=run, name="narwhal-prepare-replays", daemon=True)
    _PREPARE_STATE["thread"] = thread
    thread.start()
    return len(pending)


def _prepared_replay(geom):
    """The background-prepared exact shape for `geom`'s recipe, decoded, or None."""
    try:
        raw = geom.GetUserString(_kernel().RECIPE_KEY)
    except Exception:  # noqa: BLE001
        return None
    data = _PREPARED_REPLAYS.get(raw) if raw else None
    if data is None:
        return None
    occt = _occt()
    try:
        return occt._downcast(occt.shape_from_bytes(data))
    except Exception:  # noqa: BLE001 -- undecodable: replay on demand
        _PREPARED_REPLAYS.pop(raw, None)
        return None


def _remember_subobject_replay(raw, shape):
    if not raw or shape is None:
        return
    _SUBOBJECT_REPLAYS.pop(raw, None)
    _SUBOBJECT_REPLAYS[raw] = shape
    while len(_SUBOBJECT_REPLAYS) > _SUBOBJECT_REPLAYS_MAX:
        _SUBOBJECT_REPLAYS.pop(next(iter(_SUBOBJECT_REPLAYS)))


def _native_preview():
    try:
        from . import native_preview
    except ImportError:
        import native_preview
    return native_preview


def _invert_affine16(m):
    """Inverse of a row-major affine 4x4 (16 floats), or None when singular."""
    return _native_preview().invert_affine16(m)


def subobject_parts_moved(geom, old_raw):
    """`subobject_parts(geom)` WITHOUT replaying its recipe, when `geom`'s recipe differs from
    the recipe `old_raw` (whose replayed shape is remembered) ONLY by its top-level
    ``xform`` -- i.e. the object was moved, rotated or uniformly scaled.

    A moved recipe-only solid otherwise replays its whole construction on the next pick
    (MEASURED: 2.0 s for one validated prism). `from_recipe` applies ``xform`` LAST, so the
    new shape is the remembered one moved by ``new @ inverse(old)`` -- the same exact OCCT
    transform `transform_geometry` applies to masters -- and the topology (hence every
    face/edge/vertex id) is unchanged. Returns None (the caller replays) for anything else.
    The shape is used for picking only; it is never registered or saved.
    """
    occt = _occt()
    if occt is None or not isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface)):
        return None
    k = _kernel()
    old_shape = _SUBOBJECT_REPLAYS.get(old_raw) if old_raw else None
    if old_shape is None or k.master_of(geom) is not None:
        return None
    try:
        import json
        new_raw = geom.GetUserString(k.RECIPE_KEY)
        old, new = json.loads(old_raw), json.loads(new_raw)
        if not isinstance(old, dict) or not isinstance(new, dict):
            return None
        old_x = old.pop("xform", None) or _IDENTITY16
        new_x = new.pop("xform", None) or _IDENTITY16
        if old != new:
            return None
        inv = _invert_affine16(old_x)
        if inv is None:
            return None
        delta = _mat_mul(new_x, inv)
        if not occt.is_similarity(delta):
            return None
        shape = occt.transform(old_shape, delta)
        parts = occt.subobject_topology(shape)
    except Exception:  # noqa: BLE001 -- the caller falls back to an exact replay
        return None
    _remember_subobject_replay(new_raw, shape)
    parts["source"] = "recipe"
    return parts


def _subobject_source(geom):
    """``(source, topology)`` for `geom`'s parts -- ``("master"|"recipe", occt_shape)`` or
    ``("brep", r3.Brep)`` -- or ``(None, None)`` when `geom` has no faces (a curve, a
    point, a mesh).

    The ORDER is the whole point. A master-backed solid's document object may be a
    triangulated proxy, and counting ITS faces would hand the user hundreds of triangles
    to pick from (the mistake the master/proxy split keeps inviting, cf. `explode_brep`).
    So: the MASTER, else the shape rebuilt from the RECIPE (a primitive; same topology the
    boolean and STEP routes see), else the r3.Brep's own exact topology.
    """
    if not isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface)):
        return None, None
    k = _kernel()
    if _occt() is not None:
        source = "master" if k.master_of(geom) is not None else "recipe"
        shape = _prepared_replay(geom) if source == "recipe" else None
        if shape is None:
            shape = _occt_operand(geom)
        if shape is not None:
            return source, shape
    if isinstance(geom, r3.Brep):
        return "brep", geom
    if isinstance(geom, r3.Extrusion):
        return "brep", geom.ToBrep(True)
    return "brep", r3.Brep.CreateFromSurface(geom)


def _brep_face_triangles(brep, face):
    """Hit-test triangles for one rhino3dm brep face (the no-master route). A planar face
    with one loop is ear-clipped INSIDE its trim (a circular cap is a disc, not its square
    surface); anything else is an adaptive grid over the face's surface domain."""
    try:
        from . import tessellate
    except ImportError:  # support direct-file loading outside the package
        import tessellate

    def xyz(p):
        return (p.X, p.Y, p.Z)

    try:
        planar = face.IsPlanar() and len(face.Loops) == 1
    except Exception:  # noqa: BLE001
        planar = False
    if planar:
        pts = _loop_points_3d(brep, face.OuterLoop)
        if len(pts) >= 3:
            du, dv = face.Domain(0), face.Domain(1)
            n = face.NormalAt((du.T0 + du.T1) / 2.0, (dv.T0 + dv.T1) / 2.0)
            u_axis, v_axis = tessellate.plane_basis((n.X, n.Y, n.Z))
            tris = tessellate.ear_clip(tessellate.project_to_plane(pts, pts[0], u_axis,
                                                                   v_axis))
            if len(tris) == len(pts) - 2:
                return [(pts[i], pts[j], pts[k]) for i, j, k in tris]
    us = _surface_axis_params(face, 0, CURVE_CHORD_TOL)
    vs = _surface_axis_params(face, 1, CURVE_CHORD_TOL)
    if us is None or vs is None:
        return []          # refused by name (`last_surface_display_refusal`): no triangles
    grid = _grid_points(face, us, vs)
    out = []
    for i in range(len(us) - 1):
        for j in range(len(vs) - 1):
            a, b = xyz(grid[i][j]), xyz(grid[i + 1][j])
            c, d = xyz(grid[i + 1][j + 1]), xyz(grid[i][j + 1])
            out.extend([(a, b, c), (a, c, d)])
    return out


def _brep_edge_polyline(edge):
    """Samples of a rhino3dm brep edge's exact curve: the two ends if it is straight, else
    as many as the display chord tolerance needs."""
    try:
        steps = 1 if edge.IsLinear() else _edge_display_segments(edge, CURVE_CHORD_TOL)
    except Exception:  # noqa: BLE001
        steps = 64
    d = edge.Domain
    out = []
    for i in range(steps + 1):
        p = edge.PointAt(d.T0 + (d.T1 - d.T0) * i / steps)
        out.append((p.X, p.Y, p.Z))
    return out


def subobject_parts(geom):
    """The faces, edges, and vertices of a surface, polysurface, or solid for
    Ctrl+Shift sub-object picking. Returns None for geometry with no faces.

    Return shape -- WORLD coordinates, every point an ``(x, y, z)`` float tuple::

        {"faces":    [(face_id,   [(p, q, r),...]),...],   # triangles, hit-test only
         "edges":    [(edge_id,   [p0, p1,...]),...],      # polyline ON the exact curve
         "vertices": [(vertex_id, p),...],
         "source":   "master" | "recipe" | "brep"}

    Ids are positive ints, STABLE for an unchanged object (the same every call, and after a
    save + reload), and are exactly what `extract_subobject(geom, kind, id)` takes. Ids are
    per KIND (face 1 and edge 1 are different things) and need not be contiguous: a
    degenerated edge (a cone apex) is omitted rather than renumbering the rest.

    Topology comes from the MASTER / recipe shape (see `_subobject_source`), so a box minus
    a cylinder is its 7 real faces, never its proxy's triangles; a cylinder is 3 faces, 3
    edges (its seam and two circles, each ONE edge) and 2 vertices.

    Not cached: the caller should keep the result for an object until it changes.
    """
    try:
        raw = geom.GetUserString(_kernel().RECIPE_KEY)   # read BEFORE the replay
    except Exception:  # noqa: BLE001
        raw = None
    source, topo = _subobject_source(geom)
    if source is None or topo is None:
        return None
    if source in ("master", "recipe"):
        parts = _occt().subobject_topology(topo)
        parts["source"] = source
        if source == "recipe":
            _remember_subobject_replay(raw, topo)
        return parts
    faces = [(i + 1, _brep_face_triangles(topo, topo.Faces[i])) for i in range(len(topo.Faces))]
    edges = [(i + 1, _brep_edge_polyline(topo.Edges[i])) for i in range(len(topo.Edges))]
    verts = []
    for i in range(len(topo.Vertices)):
        p = topo.Vertices[i].Location
        verts.append((i + 1, (p.X, p.Y, p.Z)))
    return {"faces": faces, "edges": edges, "vertices": verts, "source": "brep"}


def extract_subobject(geom, kind, sub_id):
    """the EXACT geometry of one part of `geom` -- what the reference CAD application's ExtractSrf / DupEdge
    give. `kind` is ``"face"``, ``"edge"`` or ``"vertex"``; `sub_id` an id from
    `subobject_parts(geom)`.

    * ``"edge"``   -> an `r3.NurbsCurve` built from the exact edge (a circle is the reference CAD application's
      9-point rational quadratic, a straight edge a degree-1 line).
    * ``"face"``   -> a single-face `r3.Brep`. On the master/recipe route it carries a
      ``face`` recipe (``{"kind": "face", "index": id, "a": parent}``) and its own OCCT
      master, exactly as `explode_brep`'s pieces do, so it is exact, survives save/reload,
      booleans and moves. On the brep route it is `BrepFace.DuplicateFace` -- the real
      trimmed face, copied.
    * ``"vertex"`` -> an `r3.Point3d`.

    The source document object is never modified. Raises `SubObjectError` for an unknown
    kind, an id out of range, or geometry with no faces.
    """
    if kind not in SUBOBJECT_KINDS:
        raise SubObjectError(f"unknown sub-object kind {kind!r}; expected one of "
                             f"{', '.join(SUBOBJECT_KINDS)}")
    source, topo = _subobject_source(geom)
    if source is None or topo is None:
        raise SubObjectError(f"{type(geom).__name__} has no faces, edges or vertices to pick")
    i = int(sub_id)
    if source in ("master", "recipe"):
        occt = _occt()
        k = _kernel()
        try:
            if kind == "edge":
                return curve_from_recipe(occt.edge_at(topo, i))
            if kind == "vertex":
                return r3.Point3d(*occt.vertex_at(topo, i))
            face = occt.face_at(topo, i)
        except occt.KernelError as e:
            raise SubObjectError(str(e)) from e
        parent = k.recipe_of(geom)
        if parent:
            return occt_backed(face, {"kind": "face", "index": i, "a": parent})
        proxy = _proxy_from_occt(face)
        k.register_master(proxy, face)
        return proxy
    table = {"face": topo.Faces, "edge": topo.Edges, "vertex": topo.Vertices}[kind]
    if i < 1 or i > len(table):
        raise SubObjectError(f"{kind} id {i} out of range; this object has {len(table)} "
                             f"{kind}s numbered 1..{len(table)}")
    if kind == "face":
        return table[i - 1].DuplicateFace(False)
    if kind == "edge":
        return table[i - 1].ToNurbsCurve()
    return r3.Point3d(table[i - 1].Location.X, table[i - 1].Location.Y,
                      table[i - 1].Location.Z)


# --------------------------------------------------------------------------
# Move a sub-object of a solid
# --------------------------------------------------------------------------

#: A moved face's corners count as coplanar within this fraction of the solid's size.
#: Far below any visible bend, and well above double-precision noise.
SUBOBJECT_PLANAR_TOL = 1e-9


def _polyhedron_signed_volume(occt, verts, faces):
    """Signed volume of `faces` (planar_polyhedron loops, outer wound outward, holes
    opposite) over `verts`, computed by `narwhal_pure_core`. Positive for an outward solid."""
    try:
        from . import native_preview
    except ImportError:  # support direct-file loading outside the package
        import native_preview
    return native_preview.polyhedron_signed_volume(verts, faces)


def _matrix_vector(matrix, vector):
    """The affine matrix's linear part applied to ``vector`` (no translation)."""
    return tuple(sum(matrix[r * 4 + c] * float(vector[c]) for c in range(3))
                 for r in range(3))


def _translation_matrix(vector):
    out = list(_IDENTITY16)
    out[3], out[7], out[11] = (float(c) for c in vector)
    return out


def _copy_geometry_user_strings(source, target):
    """Copy document metadata without copying representation/master bookkeeping."""
    getter = getattr(source, "GetUserStrings", None)
    if not callable(getter):
        return
    try:
        for key, value in getter() or ():
            if key not in _REPRESENTATION_KEYS:
                target.SetUserString(key, value)
    except Exception:  # noqa: BLE001
        pass


_REPLAYABLE_MODIFIERS = ("fillet", "chamfer", "local_move")


def _modifier_base(recipe):
    base = recipe
    while isinstance(base, dict) and base.get("kind") in _REPLAYABLE_MODIFIERS:
        base = base.get("a")
    return base


def _replace_modifier_base(recipe, replacement):
    if recipe.get("kind") not in _REPLAYABLE_MODIFIERS:
        return replacement
    updated = dict(recipe)
    updated["a"] = _replace_modifier_base(recipe["a"], replacement)
    return updated


def _move_modified_box_face(geom, shape, selected, vector, recipe, base, occt):
    matrix = base.get("xform") or _IDENTITY16
    origin = tuple(float(matrix[r * 4 + 3]) for r in range(3))
    dimensions = [float(base[key]) for key in ("dx", "dy", "dz")]
    candidates = []
    for axis_index, dimension in enumerate(dimensions):
        axis = _matrix_vector(matrix, tuple(1.0 if i == axis_index else 0.0
                                            for i in range(3)))
        scale = math.sqrt(sum(c * c for c in axis))
        if scale <= 1e-12:
            continue
        unit = tuple(c / scale for c in axis)
        if abs(sum(a * b for a, b in zip(selected[3], unit))) < 1.0 - 1e-8:
            continue
        far = tuple(origin[i] + axis[i] * dimension for i in range(3))
        for side, plane_origin in (("min", origin), ("max", far)):
            distance = abs(sum((selected[0][i] - plane_origin[i]) * unit[i]
                               for i in range(3)))
            candidates.append((distance, axis_index, side, unit, scale, dimension))
    if not candidates:
        raise ValueError("that planar face is not a surviving side of the base box recipe")
    distance, axis_index, side, unit, scale, old_dimension = min(candidates)
    world_size = max(1.0, *(abs(d) * scale for d in dimensions))
    if distance > 1e-8 * world_size:
        raise ValueError("that planar face is not on a side plane of the base box recipe")

    v = tuple(float(c) for c in vector)
    along = sum(a * b for a, b in zip(v, unit))
    residual = math.sqrt(sum((a - along * b) ** 2 for a, b in zip(v, unit)))
    tol = 1e-9 * max(world_size, math.sqrt(sum(c * c for c in v)), 1.0)
    if residual > tol:
        raise ValueError("a filleted box face can only move along its normal; a lateral move "
                         "cannot replay the exact rolling surfaces")
    if abs(along) <= tol:
        raise ValueError("the requested face move has zero distance along its normal")
    new_dimension = (old_dimension + along / scale if side == "max"
                     else old_dimension - along / scale)
    if new_dimension * scale <= tol:
        raise ValueError("that move would collapse the base box or turn it inside out")

    updated_base = dict(base)
    updated_base[("dx", "dy", "dz")[axis_index]] = new_dimension
    if side == "min":
        updated_base["xform"] = _mat_mul(_translation_matrix(v), matrix)
    updated_recipe = _replace_modifier_base(recipe, updated_base)
    try:
        solid = occt.from_recipe(updated_recipe)
    except _kernel().KernelError as e:
        raise ValueError(f"that face move cannot replay the exact edge modifiers ({e})") from e
    if not occt.is_airtight(solid):
        raise ValueError("that face move did not leave one airtight exact solid")
    before_types, after_types = occt.face_types(shape), occt.face_types(solid)
    if after_types != before_types:
        raise ValueError(f"that face move changed the analytic face types from {before_types} "
                         f"to {after_types}; it was refused rather than approximated")
    out = occt_backed(solid, updated_recipe)
    _copy_geometry_user_strings(geom, out)
    return out


def _native_move_unavailable(result):
    """Exact local moves are native-only; say so by name instead of approximating."""
    detail = result.detail if result is not None and result.detail else "native_geometry not importable"
    return f"native geometry core unavailable: exact local move refused ({detail})"


def _move_modified_box_subobject(geom, shape, kind, sub_id, vector, recipe, _base, occt,
                                 live=False, native_only=False):
    """Move only the selected final B-rep component; stretch its incident topology."""
    target = occt.local_subobject_signature(shape, kind, sub_id)
    updated_recipe = {"kind": "local_move", "a": recipe, "component": kind,
                      "index": int(sub_id), "vector": [float(c) for c in vector],
                      "target": target}
    native = _native_geometry()
    result = None
    if native is not None:
        kinds = {"face": 1, "edge": 2, "vertex": 3}
        result = native.move_component(
            geom, lambda: occt.shape_to_bytes(shape, triangles=False),
            kinds[kind], int(sub_id), vector, live=live)
    if result is not None and result.ok:
        try:
            solid = occt.shape_from_bytes(result.data)
        except _kernel().KernelError as e:
            raise ValueError(f"native local move returned an invalid exact B-rep: {e}") from e
    elif result is not None and not result.unavailable:
        raise ValueError(result.detail or
                         f"native local move failed ({result.status}, {result.refusal_reason})")
    elif native_only:
        return None
    else:
        raise ValueError(_native_move_unavailable(result))
    if result is not None and result.ok and recipe.get("kind") == "native_master":
        # Snapshot-origin edits persist their certified result, not a new replay
        # dependency on opaque source history (whose stored tolerances may be loose).
        updated_recipe = occt.native_master_recipe(solid)
    out = occt_backed(solid, updated_recipe)
    _copy_geometry_user_strings(geom, out)
    return out


def _move_extruded_cap(geom, shape, kind, sub_id, vector, occt, live=False, recipe=None):
    """'s narrow exact case: stretch one end of a straight recipe extrusion.

    The construction recipe is the geometry authority.  Changing its height/direction and,
    for the base cap, its placement rebuilds the same profile with an analytically extended
    side surface.  No display-proxy vertex participates in the operation.
    """
    if recipe is None:
        recipe = _kernel().recipe_of(geom)
    if recipe is None:
        # An imported solid's exact master is sufficient replay history; keep
        # the source untouched and let the existing solver certify the edit.
        recipe = occt.native_master_recipe(shape)
    base = _modifier_base(recipe) if isinstance(recipe, dict) else None
    recipe_kind = base.get("kind") if isinstance(base, dict) else None
    def general_exact_move():
        if not isinstance(recipe, dict):
            return None
        return _move_modified_box_subobject(
            geom, shape, kind, sub_id, vector, recipe, base, occt,
            live=live, native_only=False)

    if recipe_kind not in ("box", "cylinder", "extrusion"):
        moved = general_exact_move()
        if moved is not None:
            return moved
        raise ValueError("this exact solid has no replayable recipe for a certified local move")
    if recipe_kind == "box":
        if kind == "face":
            faces = occt.unique_faces(shape)
            i = int(sub_id)
            if i < 1 or i > len(faces):
                raise SubObjectError(
                    f"face {i} is out of range; this solid has {len(faces)} faces numbered "
                    f"1..{len(faces)}")
            selected = occt.face_plane(faces[i - 1])
            if selected is not None:
                return _move_modified_box_face(
                    geom, shape, selected, vector, recipe, base, occt)
        return _move_modified_box_subobject(
            geom, shape, kind, sub_id, vector, recipe, base, occt, live=live)
    if kind != "face":
        return general_exact_move()
    if recipe_kind == "extrusion" and (
            base.get("both")
            or base.get("draft") not in (None, 0, 0.0)
            or not bool(base.get("solid", True))):
        return general_exact_move()

    faces = occt.unique_faces(shape)
    i = int(sub_id)
    if i < 1 or i > len(faces):
        raise SubObjectError(f"face {i} is out of range; this solid has {len(faces)} faces "
                             f"numbered 1..{len(faces)}")
    selected = occt.face_plane(faces[i - 1])
    if selected is None:
        return general_exact_move()
    matrix = base.get("xform") or _IDENTITY16
    if recipe_kind == "cylinder":
        local_axis = (0.0, 0.0, float(base["height"]))
    else:
        local_axis = tuple(float(c) for c in base["dir"])
    axis = _matrix_vector(matrix, local_axis)
    old_length = math.sqrt(sum(c * c for c in axis))
    if old_length <= 1e-12:
        raise ValueError("the extrusion axis has zero length")
    u = tuple(c / old_length for c in axis)

    caps = []
    for fid, face in enumerate(faces, start=1):
        plane = occt.face_plane(face)
        if plane is None:
            continue
        alignment = abs(sum(a * b for a, b in zip(plane[3], u)))
        if alignment >= 1.0 - 1e-8:
            centre = occt.surface_centroid(face)
            caps.append((sum(a * b for a, b in zip(centre, u)), fid, centre))
    caps.sort()
    if len(caps) != 2 or i not in (caps[0][1], caps[1][1]):
        return general_exact_move()

    v = tuple(float(c) for c in vector)
    along = sum(a * b for a, b in zip(v, u))
    residual = math.sqrt(sum((a - along * b) ** 2 for a, b in zip(v, u)))
    tol = 1e-9 * max(1.0, old_length, math.sqrt(sum(c * c for c in v)))
    if residual > tol:
        raise ValueError("an end cap can only move parallel to the extrusion axis; a lateral "
                         "move would not stretch the joined surface exactly")
    if abs(along) <= tol:
        raise ValueError("the requested cap move has zero distance along the extrusion axis")

    moving_top = i == caps[1][1]
    new_length = old_length + along if moving_top else old_length - along
    if new_length <= tol:
        raise ValueError("that move would collapse the extrusion or turn it inside out")
    ratio = new_length / old_length
    updated_base = dict(base)
    if recipe_kind == "cylinder":
        updated_base["height"] = float(base["height"]) * ratio
    else:
        updated_base["dir"] = [float(c) * ratio for c in base["dir"]]
    if not moving_top:
        updated_base["xform"] = _mat_mul(_translation_matrix(v), matrix)
    updated = _replace_modifier_base(recipe, updated_base)

    try:
        solid = occt.from_recipe(updated)
    except _kernel().KernelError as e:
        raise ValueError(f"that cap move does not leave a valid exact extrusion ({e})") from e
    if not occt.is_airtight(solid):
        raise ValueError("that cap move did not leave one airtight solid")
    before_types, after_types = occt.face_types(shape), occt.face_types(solid)
    if after_types != before_types:
        raise ValueError(f"that cap move changed the analytic face types from {before_types} "
                         f"to {after_types}; it was refused rather than approximated")
    out = occt_backed(solid, updated)
    _copy_geometry_user_strings(geom, out)
    return out


def move_subobject(geom, kind, sub_id, vector, *, live=False):
    """`geom` with one FACE, EDGE or VERTEX moved, as a NEW exact object.

    (the command behavior, the command behavior): "Select a face. Pick a point to move
    from. Pick a point to move to." The neighbouring faces follow, staying attached.
    `kind` is one of `SUBOBJECT_KINDS` and `sub_id` is 's id (`subobject_parts`).

    Returns a NEW proxy with its exact master and recipe registered, so it survives save
    + reload. The caller puts it in place of the old object (`NarwhalModel.replace_geometry`)
    and must re-read the sub-object ids, which can change. `geom` is not modified.

    Recipe-backed boxes use the authoritative native local-move core first. A moved corner
    may turn its three incident planes into exact BSpline surfaces; that is real boundary
    representation geometry, not a faceted proxy. Extrusions retain their analytic cap
    resize fast path, while lateral faces, edges and vertices route through the same general
    certified local-move engine instead of an old recipe-family refusal. A native
    refusal/error is final. Only when that core is unavailable does the complete
    compatibility path below rebuild supported exact geometry. Raises ValueError, naming the reason and
    changing nothing, when the available exact path cannot certify the result, or when no
    exact solid exists behind `geom`; bad kinds and ids raise SubObjectError.
    """
    occt = _occt()
    if occt is None:
        raise ValueError("moving a sub-object needs the OCCT kernel, which is not installed")
    if kind not in SUBOBJECT_KINDS:
        raise SubObjectError(f"unknown sub-object kind {kind!r}; expected one of "
                             f"{', '.join(SUBOBJECT_KINDS)}")
    source, shape = _subobject_source(geom)
    if source not in ("master", "recipe"):
        raise ValueError("that object has no exact BRep (no master and no recipe), so its "
                         "parts cannot be moved exactly")
    recipe = _kernel().recipe_of(geom)
    if recipe is None:
        recipe = occt.native_master_recipe(shape)
    base = _modifier_base(recipe) if isinstance(recipe, dict) else None
    if isinstance(recipe, dict) and recipe.get("kind") in ("local_move", "native_master"):
        current_parts = {"face": occt.unique_faces, "edge": occt._unique_edges,
                         "vertex": occt._unique_vertices}[kind](shape)
        i = int(sub_id)
        if i < 1 or i > len(current_parts):
            raise SubObjectError(f"{kind} {i} is out of range; this solid has "
                                 f"{len(current_parts)} {kind}s numbered 1..{len(current_parts)}")
        native_result = _move_modified_box_subobject(
            geom, shape, kind, i, vector, recipe, base, occt,
            live=live, native_only=True)
        if native_result is not None:
            return native_result
    if isinstance(base, dict) and base.get("kind") == "box":
        box_parts = {"face": occt.unique_faces, "edge": occt._unique_edges,
                     "vertex": occt._unique_vertices}[kind](shape)
        i = int(sub_id)
        if i < 1 or i > len(box_parts):
            raise SubObjectError(f"{kind} {i} is out of range; this solid has "
                                 f"{len(box_parts)} {kind}s numbered 1..{len(box_parts)}")
        native_result = _move_modified_box_subobject(
            geom, shape, kind, i, vector, recipe, base, occt,
            live=live, native_only=True)
        if native_result is not None:
            return native_result
    if len(occt.unique_faces(shape)) == 1 and not occt.is_airtight(shape):
        # Standalone exact surfaces (including Sweep1) are one FACE rather than one SOLID.
        # The same native/local engine rebuilds their boundary and returns one valid face;
        # it must not pretend the intentionally open result is airtight.
        return _move_modified_box_subobject(
            geom, shape, kind, sub_id, vector, recipe, base, occt,
            live=live, native_only=False)
    try:
        verts, faces, edges = occt.planar_polyhedron(shape)
    except _kernel().KernelError as e:
        try:
            return _move_extruded_cap(geom, shape, kind, sub_id, vector, occt, live=live,
                                     recipe=recipe)
        except ValueError as cap_error:
            raise cap_error from e
    table = {"face": faces, "edge": edges, "vertex": verts}[kind]
    i = int(sub_id)
    if i < 1 or i > len(table):
        raise SubObjectError(f"{kind} {i} is out of range; this solid has {len(table)} "
                             f"{kind}s numbered 1..{len(table)}")
    if isinstance(recipe, dict):
        # A planar source need not stay planar after editing. Try the certified native
        # engine before the planar-only compatibility path, regardless of recipe family.
        native_result = _move_modified_box_subobject(
            geom, shape, kind, i, vector, recipe, base, occt,
            live=live, native_only=True)
        if native_result is not None:
            return native_result
    if kind == "face":
        moved = {j for loop in faces[i - 1] for j in loop}
    else:
        moved = set(edges[i - 1]) if kind == "edge" else {i}
    dx, dy, dz = (float(c) for c in vector)
    new = [((x + dx, y + dy, z + dz) if j in moved else (x, y, z))
           for j, (x, y, z) in enumerate(verts, start=1)]
    size = max(max(p[a] for p in verts) - min(p[a] for p in verts) for a in range(3))
    tol = SUBOBJECT_PLANAR_TOL * max(1.0, size)
    for fid, loops in enumerate(faces, start=1):
        n = occt._newell([new[j - 1] for j in loops[0]])
        pts = [new[j - 1] for loop in loops for j in loop]       # holes must stay in plane too
        length = math.sqrt(sum(c * c for c in n))
        if length <= tol * tol:
            raise ValueError(f"that move would collapse face {fid} to nothing")
        unit = tuple(c / length for c in n)
        c0 = tuple(sum(p[a] for p in pts) / len(pts) for a in range(3))
        off = max(abs(sum((p[a] - c0[a]) * unit[a] for a in range(3))) for p in pts)
        if off > tol:
            raise ValueError(
                f"that move would bend face {fid} out of plane (a corner {off:.4g} off its "
                f"plane) -- only moves that keep every face planar are built")

    # inside-out is a property of the SOLID, not of one face. A face's normal may
    # legitimately reverse -- a pocket floor raised past the rim turns the
    # pocket into a boss, so its walls now face outward the other way, and the result is
    # a valid airtight solid (20x20x10 box, 10x10 pocket 6 deep, floor +7 -> volume
    # 4000 + 100). The old per-face test refused exactly that. A solid that really turns
    # inside out (a box's top pushed through its bottom) has signed volume with
    # the original windings; one that passes through itself is refused by the kernel's
    # self-intersection check in the native "polyhedron" recipe.
    if _polyhedron_signed_volume(occt, new, faces) <= tol * size * size:
        raise ValueError("that move would turn the solid inside out")
    recipe = {"kind": "polyhedron", "vertices": [list(p) for p in new],
              "faces": [[list(loop) for loop in loops] for loops in faces]}
    try:
        solid = occt.from_recipe(recipe)
    except _kernel().KernelError as e:
        raise ValueError(f"that move does not leave a valid solid ({e})") from e
    out = occt_backed(solid, recipe)
    _copy_geometry_user_strings(geom, out)
    return out


# --------------------------------------------------------------------------
# object DETAILS -- the data behind the Properties panel
# --------------------------------------------------------------------------

def _analysis():
    try:
        from . import analysis
    except ImportError:  # support direct-file loading outside the package
        import analysis
    return analysis


def _num(v):
    """A measurement as text: 12 significant digits, so an exact value reads exact."""
    return f"{float(v) + 0.0:.12g}"          # + 0.0 turns -0.0 into 0


def _pt3(p):
    x, y, z = (p.X, p.Y, p.Z) if hasattr(p, "X") else p
    return f"({_num(x)}, {_num(y)}, {_num(z)})"


def _curve_details(geom, measure=True):
    """Rows for a curve, in the words of the reference CAD application's `What` in the command UI."""
    rows = []
    closed = bool(geom.IsClosed)
    if isinstance(geom, r3.LineCurve):
        desc = "Line"
    elif isinstance(geom, r3.ArcCurve):
        desc = "Circle" if geom.IsCircle() else "Arc"
    elif isinstance(geom, r3.PolylineCurve):
        desc = f"{'Closed' if closed else 'Open'} polyline with {geom.PointCount} points."
    elif isinstance(geom, r3.PolyCurve):
        desc = (f"{'Closed' if closed else 'Open'} polycurve with {geom.SegmentCount} "
                f"curve segments.")
    elif geom.IsCircle():
        desc = "NURBS circle"
    elif geom.IsArc():
        desc = "NURBS arc"
    elif geom.IsPeriodic:
        desc = "Periodic NURBS curve"
    else:
        desc = f"{'Closed' if closed else 'Open'} NURBS curve"
    rows.append(("Description", desc))
    # the SHAPE in plain words, whatever the curve's class -- every curve this app
    # draws is a NurbsCurve, so the class alone would call a straight line a NURBS curve.
    if geom.IsCircle():
        shape = "circle"
    elif geom.IsArc():
        shape = "arc"
    elif geom.IsEllipse():
        shape = "ellipse"
    elif geom.IsLinear():
        shape = "line"
    elif geom.IsPolyline():
        shape = "polyline"
    else:
        shape = "free-form"
    rows.append(("Shape", shape))
    nc = geom if isinstance(geom, r3.NurbsCurve) else geom.ToNurbsCurve()
    if nc is not None:
        rows.append(("Degree", str(nc.Degree)))
        # wording: "control points: rational, count=%d" / "non-rational"
        rows.append(("Control points", f"{'rational' if nc.IsRational else 'non-rational'}, "
                                       f"count={len(nc.Points)}"))
    if shape in ("circle", "arc"):
        c = geom.TryGetCircle(1e-9) if shape == "circle" else geom.TryGetArc(1e-9)
        if c is not None:
            rows.append(("Center", _pt3(c.Center)))
            rows.append(("Radius", _num(c.Radius)))
    rows.append(("Closed", "yes" if closed else "no"))
    if not measure:
        return rows
    an = _analysis()
    try:
        rows.append(("Length", _num(an.curve_length(geom))))
    except an.CurveLengthError as err:
        rows.append(("Length", f"cannot be measured exactly ({err.reason})"))
    if closed:
        got = an.planar_curve_area_centroid(geom)
        if got is not None:
            rows.append(("Area", _num(got[0])))
    return rows


#: Measurement rows omitted by ``object_details(..., measure=False)`` because tight
#: bounding boxes and mass properties can dominate the cost for complex solids.
MEASURE_ROWS = ("Length", "Area", "Volume", "Bounding box", "Size")


def object_details_fingerprint(geom, *, source=None):
    """Properties value identity, including representation wording, not display IDs.

    Existing SDK/native serialization supplies the value; no geometry is computed.
    Extrusion rows also describe their document-side path/profile, so they require
    the full document value even when topology came from a recipe/master.
    """
    if isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface)):
        hint = None if isinstance(geom, r3.Extrusion) else source
        value = subobject_source_fingerprint(geom, source=hint)
        return (value, _kernel().describe(geom)) if value is not None else None
    return curve_fingerprint(geom)


def object_details(geom, measure=True):
    """Return ordered ``(label, value)`` rows for the Object Properties panel.

    ``measure=False`` omits ``MEASURE_ROWS`` so expensive geometric measurements are only
    computed when the Details view requests them.

    the reference CAD application's Object properties page has a Details button, "Details about the
    geometry mathematics, edges, vertices, and meshes". That is the `What` command's text
    (the command behavior, the command behavior). The wording here is taken from
    the command UI's own strings: "Valid polysurface.", "closed solid %s" / "open %s" and
    "%s with %d surfaces.", "Open/Closed/Periodic NURBS curve", "NURBS circle", "Line",
    "Open polyline with %d points.", "control points: rational, count=%d", "Closed polygon
    mesh:" + "%d vertices, %d faces", "Point at (...)".

    Rows, in order:
    * always ``Type`` (point / curve / surface / polysurface / extrusion / mesh, the
      `Valid %s.` word) and ``Description``;
    * a curve: Shape, Degree, Control points, Center + Radius for an arc or
      circle, Closed, Length (exact), and Area for a closed planar curve (exact);
    * a surface or polysurface: Faces, Edges, Vertices, Face types (``PLANE 6, CYLINDER
      1``), Airtight, Representation (`kernel.describe`), Source;
    * Bounding box and Size; then Area and, for a closed solid, Volume.

    THE RULE, which is what this function is for: a solid is described from its MASTER
    (or the shape rebuilt from its recipe), never from the display proxy. A proxy that
    claims a master that is MISSING (and has no recipe) gets no face count and no
    measurement at all: its triangles are not the shape, so the rows say "unknown".
    A brep with no master or recipe is described from its own faces. If it is
    MESH_DERIVED, the Representation row says "faceted", because the facets ARE that
    object.
    """
    if geom is None:
        raise ValueError("object_details: no geometry")
    an = _analysis()
    if isinstance(geom, (r3.Point, r3.Point3d)):
        loc = geom.Location if isinstance(geom, r3.Point) else geom
        return [("Type", "point"), ("Description", f"Point at {_pt3(loc)}.")]
    if isinstance(geom, r3.Curve):
        rows = [("Type", "curve")] + _curve_details(geom, measure)
        if not measure:
            return rows
        lo, hi = an.bounding_box(geom)
        return rows + _bbox_rows(lo, hi)
    if isinstance(geom, r3.Mesh):
        closed = bool(geom.IsClosed)
        rows = [("Type", "mesh"),
                ("Description", f"{'Closed' if closed else 'Open'} polygon mesh: "
                                f"{len(geom.Vertices)} vertices, {len(geom.Faces)} faces"),
                ("Closed", "yes" if closed else "no")]
        if not measure:
            return rows
        bb = geom.GetBoundingBox()
        return rows + _bbox_rows(bb.Min, bb.Max)
    if not isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface)):
        return [("Type", type(geom).__name__),
                ("Description", "details for this object type are not implemented yet")]

    k = _kernel()
    occt = _occt()
    source, topo = _subobject_source(geom)
    broken = (source == "brep" and k.representation_of(geom) == k.ANALYTIC_MASTER)
    is_extrusion = isinstance(geom, r3.Extrusion)
    rows = []
    if broken:
        # The proxy says it stands for a master that is not registered, and there is no
        # recipe to rebuild one from. Its faces are triangles, not the shape.
        unknown = "unknown -- the analytic master is missing; this is only its display mesh"
        rows += [("Type", "polysurface"), ("Description", unknown), ("Faces", unknown),
                 ("Edges", unknown), ("Vertices", unknown),
                 ("Representation", k.describe(geom))]
        return rows
    if source in ("master", "recipe"):
        faces = len(occt.unique_faces(topo))
        edges = len(occt._unique_edges(topo))
        verts = len(occt._unique_vertices(topo))
        types = occt.face_types(topo)
        closed = bool(occt.is_airtight(topo))
    else:
        faces, edges, verts = len(topo.Faces), len(topo.Edges), len(topo.Vertices)
        types = None
        closed = bool(getattr(topo, "IsSolid", False))
    if is_extrusion:
        kind = "extrusion"
    elif faces == 1:
        kind = "surface"
    else:
        kind = "polysurface"
    if faces == 1:
        desc = "closed surface" if closed else "surface"
    else:
        phrase = "closed solid polysurface" if closed else "open polysurface"
        desc = f"{phrase} with {faces} surfaces."
    rows += [("Type", kind), ("Description", desc)]
    if is_extrusion:
        rows += _extrusion_rows(geom)
    rows += [("Faces", str(faces)), ("Edges", str(edges)), ("Vertices", str(verts))]
    if types is not None:
        rows.append(("Face types", ", ".join(f"{t} {n}" for t, n in sorted(
            types.items(), key=lambda kv: (-kv[1], kv[0])))))
    rows.append(("Airtight", "yes" if closed else "no"))
    rows.append(("Representation", k.describe(geom)))
    rows.append(("Source", {"master": "analytic master (OCCT)",
                            "recipe": "rebuilt from its recipe (OCCT)",
                            "brep": "its own faces (no master, no recipe)"}[source]))
    if not measure:
        return rows
    if source in ("master", "recipe"):
        lo, hi = occt.tight_bbox(topo)
        rows += _bbox_rows(lo, hi)
        mp = occt.mass_properties(topo, solid=closed)
        rows.append(("Area", _num(mp["area"])))
        if closed:
            rows.append(("Volume", _num(mp["volume"])))
    else:
        lo, hi = an.bounding_box(topo)
        rows += _bbox_rows(lo, hi)
        try:
            rows.append(("Area", _num(an.surface_area(topo))))
            if closed:
                rows.append(("Volume", _num(an.solid_volume(topo))))
        except an.TrimmedFaceError:
            rows.append(("Area", "unavailable (trimmed face without exact shape)"))
            if closed:
                rows.append(("Volume", "unavailable (trimmed face without exact shape)"))
    return rows


def _extrusion_rows(geom):
    """Describe an extrusion's caps and outer and inner profile curves."""
    rows = []
    try:
        top, bottom = bool(geom.IsCappedAtTop), bool(geom.IsCappedAtBottom)
        caps = ("start and end capped" if top and bottom else
                "start capped" if bottom else "end capped" if top else "not capped")
        rows.append(("End caps", caps))
        n = int(geom.ProfileCount)
        if n >= 1:
            prof = geom.Profile3d(0, 0.0)
            words = "Closed" if prof.IsClosed else "Open"
            if isinstance(prof, r3.PolyCurve):
                desc = f"{words} polycurve with {prof.SegmentCount} curve segments."
            else:
                desc = f"{words} {type(prof).__name__}"
            rows.append(("Outer profile", desc))
        if n > 1:
            rows.append(("Inner profiles", str(n - 1)))
        a, b = geom.PathStart, geom.PathEnd
        rows.append(("Path", f"{_pt3(a)} to {_pt3(b)}"))
    except Exception:  # noqa: BLE001
        pass
    return rows


def _bbox_rows(lo, hi):
    lo = (lo.X, lo.Y, lo.Z) if hasattr(lo, "X") else tuple(lo)
    hi = (hi.X, hi.Y, hi.Z) if hasattr(hi, "X") else tuple(hi)
    spans = [b - a for a, b in zip(lo, hi)]
    # a flat object's thickness is rounding noise (a circle read 1.8e-15 tall): show 0
    floor = 1e-12 * max(1.0, max(spans))
    return [("Bounding box", f"{_pt3(lo)} to {_pt3(hi)}"),
            ("Size", " x ".join(_num(s if s > floor else 0.0) for s in spans))]


def rehydrate_master(geom, replayed=None):
    """Rebuild and re-register `geom`'s analytic master from its recipe. True if restored.

    THE SAVE/RELOAD STORY. Masters live in a process-local registry, deliberately:
    a stale id must not survive a reload and be believed. So a reopened document holds a
    display proxy whose master id dangles, and `kernel.honesty_problem` correctly reports

        solid is tagged 'analytic-master' but NO master is registered for it

    in a fresh process reading a file the previous one wrote. The honesty layer was
    telling the truth -- the analytic geometry really was gone.

    What persists is the RECIPE, because user strings survive the `.3dm` (tag,
    master id and recipe all round-trip). Since a boolean records its whole
    construction TREE, so this rebuilds the master exactly and re-registers it.

    Returns False when there is no recipe to rebuild from, and DEMOTES the proxy to
    MESH_DERIVED in that case -- a solid must not keep claiming an analytic master it cannot
    produce.

    `replayed`: the exact bytes `from_recipe` would read back, when already built.
    """
    k = _kernel()
    if k.master_of(geom) is not None:
        return True
    # Only a PROXY gets a master. A primitive brep is analytic on its own and must keep its
    # own ANALYTIC tag rather than being relabelled a proxy. The test is "does it carry a
    # master key" -- replaced a test on the recipe KIND (`== "boolean"`), which left every
    # newer master kind (chamfer, pipe, cap) BROKEN after a reload. of fillet,
    # chamfer, pipe+cap and boolean saved together, only the boolean came back.
    if not k.master_key_of(geom):
        return False
    recipe = k.recipe_of(geom)
    occt = _occt()
    if not recipe or occt is None:
        if k.master_key_of(geom):
            k.drop_master(geom)
        return False
    try:
        shape = (occt.from_recipe(recipe) if replayed is None
                 else occt._downcast(occt.shape_from_bytes(replayed)))
    except Exception:  # noqa: BLE001
        if k.master_key_of(geom):
            k.drop_master(geom)
        return False
    k.register_master(geom, shape)
    k.record_recipe(geom, recipe)
    return True


#: Solids whose recipes are replayed at once when a document opens.
REPLAY_THREADS = 4
#: Memory that must be free for each of them, beyond what is reserved for the app.
REPLAY_THREAD_BYTES = 512 * 1024 * 1024
#: Recipe text gathered, and exact results held, before solids are registered.
REPLAY_WINDOW_BYTES = 64 * 1024 * 1024
REPLAY_KEEP_BYTES = 256 * 1024 * 1024


def _replay_threads():
    """How many recipes may be replayed at once now; under 2 means one at a time."""
    import os

    room = _memory_available()
    free = REPLAY_THREADS if room is None else max(
        0, room - PREFETCH_MEMORY_RESERVE) // REPLAY_THREAD_BYTES
    return min(REPLAY_THREADS, os.cpu_count() or 1, free)


def _with_replays(objects):
    """``(geom, exact bytes or None)`` for each of `objects`, in order.

    Independent recipes are replayed side by side in the geometry core, a bounded window at
    a time. None means `rehydrate_master` replays that object itself: it has no master to
    restore, an operation in its recipe has to run alone, or its replay failed -- so an
    error is always raised by, and charged to, its own object.
    """
    ready = _occt() is not None and _native_geometry() is not None
    threads = _replay_threads() if ready else 0
    window, size = [], 0
    for geom in objects:
        recipe = None
        if threads > 1:
            try:
                k = _kernel()
                if k.master_key_of(geom) and k.master_of(geom) is None:
                    recipe = k.recipe_of(geom)
                    recipe = recipe and _occt().replay_payload(recipe)
            except Exception:  # noqa: BLE001 -- replaying it alone reports this
                recipe = None
        window.append((geom, recipe))
        size += len(recipe or "")
        if size >= REPLAY_WINDOW_BYTES:
            yield from _replay_window(window, threads)
            window, size = [], 0
    yield from _replay_window(window, threads)


def _replay_window(window, threads):
    recipes = [recipe for _geom, recipe in window if recipe]
    results = iter(_native_geometry().replay_recipes(recipes, threads, REPLAY_KEEP_BYTES)
                   if len(recipes) > 1 else [None] * len(recipes))
    for geom, recipe in window:
        result = next(results) if recipe else None
        yield geom, result.data if result is not None and result.ok else None


def rehydrate_document(objects, tolerance=None, source=None):
    """Restore every analytic master in a just-loaded document. Returns (restored, lost).

    Call this right after reading a file. `objects` is any iterable of geometry.

    a brep with NO recipe -- every polysurface in a file from real the reference CAD application, and our own
    recipe-less exact results -- is ADOPTED from its own faces (`adopt_brep`), so it
    measures, booleans, exports and draws like anything we made. `last_adoption` says how
    many were adopted and why any were not. `tolerance` is the file's absolute tolerance.

    `source`, when `objects` are a file's objects in order, lets the per-object work run in
    worker processes (`prefetch_document`): ``{"path", "stat": os.stat taken BEFORE the
    file was read, "workers": start_open_workers(path), "meanwhile": callables to run
    here while they work}``. Every master is still registered here, before this returns.
    """
    restored = lost = 0
    adopted, declined = 0, []
    _DOC_TOLERANCE[0] = tolerance
    _DECLINED_ANALYTIC.clear()
    objects = list(objects)
    prebuilt = {}
    if source is not None:
        prebuilt = prefetch_document(source["path"], source.get("stat"), objects, tolerance,
                                     source.get("workers"), source.get("meanwhile"))
    else:
        clear_prefetch()
    for i, (geom, replayed) in enumerate(_with_replays(objects)):
        if _kernel().master_key_of(geom):
            if rehydrate_master(geom, replayed):
                restored += 1
            elif adopt_brep(geom, tolerance):
                restored += 1            # its recipe was gone, but its faces were exact
            else:
                lost += 1
        elif isinstance(geom, (r3.Brep, r3.Extrusion)):
            if adopt_brep(geom, tolerance, prebuilt=prebuilt.pop(i, None)):
                adopted += 1
            elif _LAST_ADOPT[0]:
                declined.append(_LAST_ADOPT[0])
                _DECLINED_ANALYTIC[id(geom)] = geom
    _LAST_ADOPTION[:] = [adopted, declined]
    return restored, lost


#: The open document's absolute tolerance (set by `rehydrate_document`), for display-only
#: conversions that have no model to ask.
_DOC_TOLERANCE = [None]
#: why the last `adopt_brep` declined (None when it adopted or was not eligible).
_LAST_ADOPT = [None]
#: Object identities of exact foreign Breps whose faces converted but whose closed shell did
#: not become airtight. Held strongly so ids cannot be reused; viewport-only shell drawing.
_DECLINED_ANALYTIC = {}
#: ``[adopted_count, [reasons...]]`` for the last `rehydrate_document`.
_LAST_ADOPTION = [0, []]


def last_adoption():
    """``(adopted, [why each declined])`` for the last document opened."""
    return _LAST_ADOPTION[0], list(_LAST_ADOPTION[1])


def _nurbs_curve_dict(nc):
    """A rhino3dm NurbsCurve as the kernel's nurbs dict (EUCLIDEAN poles: rhino3dm stores
    them premultiplied by W).

    SDK property reads stay in Python; dehomogenization and knot validation run in
    native pure_core via `native_preview.exact_admission_curve`."""
    from . import native_preview

    points = nc.Points
    rational = bool(nc.IsRational)
    controls = []
    for i in range(len(points)):
        cp = points[i]
        controls.extend((cp.X, cp.Y, cp.Z, cp.W if rational else 1.0))
    return native_preview.exact_admission_curve(
        int(nc.Degree), rational, bool(nc.IsPeriodic),
        controls, list(nc.Knots.ToList()),
    )


def brep_data(brep):
    """An `r3.Brep`'s own faces, edges and loops as plain data for
    `occt_backend.shape_from_brep_data`. Nothing is resampled: every surface and
    edge travels as its exact NURBS form."""
    from . import native_preview

    bedges = brep.Edges
    edge_count = len(bedges)
    edges = [_nurbs_curve_dict(bedges[i].ToNurbsCurve()) for i in range(edge_count)]
    faces = []
    bfaces = brep.Faces
    for fi in range(len(bfaces)):
        face = bfaces[fi]
        s = face.ToNurbsSurface()
        spts = s.Points
        rational = bool(s.IsRational)
        cu, cv = int(spts.CountU), int(spts.CountV)
        controls = []
        for i in range(cu):
            for j in range(cv):
                p = spts[i, j]
                controls.extend((p.X, p.Y, p.Z, p.W if rational else 1.0))
        loop_outer, loop_trim_counts, trim_edge_indices, trim_reversed = [], [], [], []
        floops = face.Loops
        for li in range(len(floops)):
            loop = floops[li]
            trims = loop.Trims
            tcount = len(trims)
            loop_outer.append(loop.LoopType == r3.BrepLoopType.Outer)
            loop_trim_counts.append(tcount)
            for t in range(tcount):
                tr = trims[t]
                trim_edge_indices.append(int(tr.EdgeIndex))
                trim_reversed.append(bool(tr.IsReversed))
        faces.append(native_preview.exact_admission_face(
            int(s.Degree(0)), int(s.Degree(1)), cu, cv, rational,
            bool(face.OrientationIsReversed), edge_count, controls,
            list(s.KnotsU.ToList()), list(s.KnotsV.ToList()),
            loop_outer, loop_trim_counts, trim_edge_indices, trim_reversed,
        ))
    return {"edges": edges, "faces": faces}


def adopt_brep(geom, tolerance=None, prebuilt=None):
    """Give a brep with no recipe and no master -- a polysurface from REAL the reference CAD application -- an OCCT
    master built from its OWN faces. Returns True when adopted.

    `prebuilt` is a worker process's outcome of THIS function for the same object
    (`prefetch_document`): ``("ok", shape)`` -- converted and checked airtight there -- or
    ``("declined", why)``. Every eligibility check below still runs here; only the
    conversion is taken from the worker.

    before: such a solid had no master and no recipe, so `exact_mass` returned
    None (no Volume), `honesty_problem` called it untagged, a boolean on it declined to the
    MESH route, STEP export refused it, and the display grid-sampled its NURBS faces
    ignoring the trims. Adopted, it is master-backed like anything we built: it measures,
    booleans, exports STEP and is drawn from the master. The document object is left
    exactly as the file had it -- it IS the exact polysurface, which is also what persists:
    a reopened file adopts it again.

    Never launders facets: a brep tagged mesh-marked triangulated, or measuring as
    a tessellation is declined, as is anything the kernel cannot build airtight when the
    brep says it is a solid. The reason is in `_LAST_ADOPT`.
    """
    _LAST_ADOPT[0] = None
    brep = _adoption_candidate(geom)
    if brep is None:
        return False
    if prebuilt is None or prebuilt[0] not in ("ok", "declined"):
        prebuilt = _conversion_outcome(brep, tolerance)
    if prebuilt[0] != "ok":
        _LAST_ADOPT[0] = prebuilt[1]
        return False
    # replaces any stale key from a past session
    _kernel().register_master(geom, prebuilt[1])
    return True


def register_exact_output(geom, recipe=None):
    """THE last step of every producer of an EXACT surface/polysurface: leave `geom` with a
    representation the exact-export gate can replay (`_occt_operand`). Returns the
    representation left on it, or None when nothing exact could be registered (the reason
    is in `_LAST_ADOPT`, and export refuses the object by name -- never a silent facet).

    BH-0014/0020/0021/0022: Split/Trim pieces, Explode faces, OffsetSrf Solid=No and
    Rebuild all made exact rhino3dm geometry and left it UNTAGGED, so STEP/STL/OBJ refused
    it in-session while a save+reopen (which adopts) made it exportable. One rule now:

    * a `recipe` (given here or already recorded) replays exactly -> tagged ANALYTIC;
    * otherwise the object's OWN exact faces become its master (`adopt_brep`, the reload
      path), so in-session state matches a reopened file. Its document form is marked
      ``exact``: the document brep IS the geometry, not a display proxy.
    """
    k = _kernel()
    if recipe is not None:
        k.record_recipe(geom, recipe)
    if k.master_of(geom) is not None:
        return k.representation_of(geom)
    if k.recipe_of(geom):
        k.tag(geom, k.ANALYTIC)
        return k.ANALYTIC
    if adopt_brep(geom):
        geom.SetUserString(k.DOCUMENT_FORM_KEY, "exact")
        return k.ANALYTIC_MASTER
    return None

def _adoption_candidate(geom):
    """`adopt_brep`'s eligibility checks: the brep form of `geom` when it may be adopted,
    else None (with the reason in `_LAST_ADOPT` when it is one the user should hear)."""
    _LAST_ADOPT[0] = None
    k, occt = _kernel(), _occt()
    if occt is None or not isinstance(geom, (r3.Brep, r3.Extrusion)):
        return None
    if k.master_of(geom) is not None or k.recipe_of(geom) or picture_frame(geom) is not None:
        return None
    if k.representation_of(geom) == k.MESH_DERIVED:
        return None
    try:
        if geom.GetUserString(k.DOCUMENT_FORM_KEY) == "triangulated":
            return None
    except Exception:  # noqa: BLE001
        pass
    brep = geom if isinstance(geom, r3.Brep) else geom.ToBrep(False)
    if brep is None or len(brep.Faces) == 0:
        return None
    if k.looks_tessellated(brep) and _faces_are_mesh_facets(brep):
        _LAST_ADOPT[0] = (f"a {len(brep.Faces)}-face brep that measures as a tessellation "
                          f"was left as it is -- it is not analytic geometry")
        return None
    return brep


def _conversion_outcome(brep, tolerance):
    """`adopt_brep`'s conversion: ``("ok", the OCCT shape of brep's own faces)``, or
    ``("declined", why)`` -- it could not be built, or a closed brep did not come out an
    airtight solid."""
    occt = _occt()
    sew = max(float(tolerance or 0.0), 1e-6)
    report = {}
    try:
        shape = occt.shape_from_brep_data(brep_data(brep), sew_tolerance=sew, report=report)
    except Exception as e:  # noqa: BLE001
        return ("declined", f"a {len(brep.Faces)}-face brep could not be converted: {e}")
    # `shape_from_brep_data` hands back a solid only after asserting it airtight, and
    # otherwise the sewn shell or compound, which holds no solid. Reuse that verdict
    # rather than traversing the shape again with `is_airtight`.
    airtight = report.get("airtight")
    if airtight is None:
        airtight = occt.is_airtight(shape)
    if brep.IsSolid and not airtight:
        return ("declined", f"a {len(brep.Faces)}-face closed brep did not convert to an "
                            f"airtight solid")
    # An airtight result was already proven valid; an OPEN shell was not. MEASURED: a
    # 2-face planar shell from a real file converted to a shape OCCT's BRepCheck rejects,
    # was adopted, and then Save refused the whole document at that master. Admit only
    # what Save admits -- the object stays its own exact NURBS polysurface.
    if not airtight and not occt.is_valid(shape):
        return ("declined", f"a {len(brep.Faces)}-face brep converted to a shape the kernel "
                            f"checker rejects (invalid topology or geometry), so it was left "
                            f"as its exact NURBS polysurface without a kernel solid")
    return ("ok", shape)


def adoption_outcome(geom, tolerance=None):
    """What `adopt_brep(geom, tolerance)` would do, without registering anything:
    ``("ok", shape)``, ``("declined", why)``, or ``("skip", None)`` (not a candidate)."""
    brep = _adoption_candidate(geom)
    if brep is None:
        return ("declined", _LAST_ADOPT[0]) if _LAST_ADOPT[0] else ("skip", None)
    return _conversion_outcome(brep, tolerance)


# ---------------------------------------------------------------------------
# OPENING A FILE IN PARALLEL. Performance only: every result is the one the serial path
# gives, and anything the workers do not deliver is computed here exactly as before.
#
# Large documents can spend substantial time adopting solids, drawing curves, and
# resampling overlay geometry on one core. Each object's work is independent, so
# `prefetch_document` starts worker processes that each read the SAME file and do a share:
#
# * a solid: `adopt_brep` itself, unchanged; the master comes back in OCCT's binary BRep
#   format (`occt_backend.shape_to_bytes`: every double written bit for bit -- OCCT only
#   re-normalises unit directions as it reads, by an ulp at most, ), with the
#   display tessellation `_master_bmesh` would compute from it;
# * a curve: its display points (`_curve_display_points` at `display_tolerance`), keyed
#   by `curve_fingerprint` -- its full openNURBS serialisation -- so they can only ever be
#   used for an identical curve. (Its layer-overlay points were computed too, for
#   `ui._layer_curve_items`; nothing in the app calls that any more -- the curve pass
#   draws from ``_curve_colour_map``—so the unused overlay payload is omitted.
#
# Nothing is deferred: every master is registered before `NarwhalModel.load` returns, and
# every eligibility check of `adopt_brep` still runs in this process. A worker result is
# used only when the file it read is byte-for-byte the file this document was read from
# (same inode, size and modification time, before and after both reads) and the object
# at that index has the same type and face count.
# ---------------------------------------------------------------------------

#: Maximum worker processes an Open starts; one core is left for the app, and every
#: worker must read the entire file.
PREFETCH_MAX_WORKERS = 8
#: - estimated milliseconds of work below which one more worker is not worth
#: starting (each costs ~1 s to start, import and read the file).
PREFETCH_MS_PER_WORKER = 1500.0
#: Empirical cost model for distributing work: solid adoption scales by face count,
#: curve display work by segment count, and a polyline only needs to be read.
PREFETCH_MS_PER_FACE = 3.25
PREFETCH_MS_PER_SEGMENT = 0.13
PREFETCH_MS_PER_POLYLINE = 0.05
#: - how long an Open waits for its workers before doing their share itself.
PREFETCH_TIMEOUT_S = 600.0

#: id(master) -> (master, flat vertex array, flat triangle array) for `_master_bmesh`;
#: the master itself is held so its id cannot be reused while the entry exists.
_PREFETCH_TESS = {}
#: curve fingerprint -> [flat point arrays] for `curve_display_bmesh` / the overlay
_PREFETCH_DISPLAY = {}
_PREFETCH_OVERLAY = {}
#: fingerprint -> [(verts, tris, real edges)]: a declined analytic Brep, drawn from its
#: exact trimmed shell without claiming that shell is an airtight master.
_PREFETCH_DECLINED = {}
# Compatibility names used by the existing Open-worker display gate. The store is the same;
# new entries may additionally carry real-edge pairs at tuple index 2.
_PREFETCH_HOLES = _PREFETCH_DECLINED
#: what the last `prefetch_document` did (`last_prefetch`)
_LAST_PREFETCH = {}

_ADDON_DIR = __import__("os").path.dirname(__import__("os").path.abspath(__file__))

#: A worker loads this module BY PATH under a bare package (as the spike suites do), so
#: the add-on's `__init__` -- which needs bpy -- never runs.
_WORKER_BOOT = (
    "import importlib.util, os, sys, types\n"
    "pkg = types.ModuleType('narwhal3d')\n"
    "pkg.__path__ = [sys.argv[1]]\n"
    "sys.modules['narwhal3d'] = pkg\n"
    "spec = importlib.util.spec_from_file_location(\n"
    "    'narwhal3d.bridge', os.path.join(sys.argv[1], 'bridge.py'))\n"
    "mod = importlib.util.module_from_spec(spec)\n"
    "sys.modules['narwhal3d.bridge'] = mod\n"
    "spec.loader.exec_module(mod)\n"
    "mod._prefetch_worker_main(sys.argv[2], sys.argv[3])\n")  # path, output file


def clear_prefetch():
    """Forget every prefetched result (a new document is being opened)."""
    _PREFETCH_TESS.clear()
    _PREFETCH_DISPLAY.clear()
    _PREFETCH_OVERLAY.clear()
    _PREFETCH_DECLINED.clear()


def last_prefetch():
    """What the last Open's workers did: ``{"workers", "seconds", "masters", "curves",
    "why"}`` -- `why` says why it ran serially or what it had to redo, else None."""
    return dict(_LAST_PREFETCH)


def curve_fingerprint(geom):
    """A digest of a curve's full openNURBS serialisation, or None (= always re-sample).

    `Encode` is deterministic, so equal digests mean equal control points, knots, weights,
    and segments.
    """
    import hashlib

    try:
        data = geom.Encode()["data"]
    except Exception:  # noqa: BLE001
        return None
    if not isinstance(data, str) or not data:
        return None
    return (type(geom).__name__, len(data),
            hashlib.blake2b(data.encode(), digest_size=16).digest())


def overlay_curve_points(curve):
    """World points along a curve, exact at its corners (a polyline keeps its kinks) --
    what the viewport's layer-colour curve overlay and the ghosts draw (`ui._curve_points`,
    which calls this; it lives here so an Open's workers can compute it)."""
    try:
        if isinstance(curve, r3.LineCurve):
            a, b = curve.PointAtStart, curve.PointAtEnd
            return [(a.X, a.Y, a.Z), (b.X, b.Y, b.Z)]
        if isinstance(curve, r3.PolylineCurve):
            return [(curve.Point(i).X, curve.Point(i).Y, curve.Point(i).Z)
                    for i in range(curve.PointCount)]
        if isinstance(curve, r3.PolyCurve):
            out = []
            for seg in curve.Explode():
                pts = overlay_curve_points(seg)
                out.extend(pts if not out else pts[1:])
            return out
        if isinstance(curve, r3.NurbsCurve) and curve.Degree == 1:
            # control points ARE the shape; Point4d is premultiplied by W
            out = []
            for i in range(len(curve.Points)):
                q = curve.Points[i]
                w = q.W or 1.0
                out.append((q.X / w, q.Y / w, q.Z / w))
            return out
        try:
            n = int(curve_display_segments(curve)) + 1
        except Exception:  # noqa: BLE001
            n = 64
        n = max(8, min(n, 512))
        return sample_curve_xyz(curve, n)
    except Exception:  # noqa: BLE001
        return []


def _flat(rows, code="d"):
    """A list of equal-length tuples as one flat `array` (exact: doubles stay doubles)."""
    from array import array

    out = array(code)
    for row in rows:
        out.extend(row)
    return out


def _rows3(flat):
    """`_flat`'s inverse for 3-tuples."""
    return list(zip(flat[0::3], flat[1::3], flat[2::3]))


def _take_prefetched(store, fp):
    """Pop one prefetched point list for fingerprint `fp`, or None."""
    if fp is None:
        return None
    lst = store.get(fp)
    if not lst:
        return None
    flat = lst.pop()
    if not lst:
        del store[fp]
    return _rows3(flat)


def take_prefetched_overlay(fp):
    """The overlay points an Open's worker computed for the curve with fingerprint `fp`
    (exactly `overlay_curve_points` of it), or None -- then compute them."""
    return _take_prefetched(_PREFETCH_OVERLAY, fp) if _PREFETCH_OVERLAY else None


def _stat_key(path):
    import os

    st = os.stat(path)
    return (st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns)


def _prefetch_tasks(objects, with_solids):
    """``(cost_ms, kind, index, type name, face count)`` for every object worth handing to
    a worker: each un-keyed Brep/Extrusion (`adopt_brep`'s candidates) and each curve."""
    k = _kernel()
    tasks = []
    for i, g in enumerate(objects):
        if isinstance(g, (r3.Brep, r3.Extrusion)):
            if not with_solids or k.master_key_of(g):
                continue
            try:
                b = g if isinstance(g, r3.Brep) else g.ToBrep(False)
                faces = len(b.Faces)
            except Exception:  # noqa: BLE001
                continue
            tasks.append((faces * PREFETCH_MS_PER_FACE, "brep", i, type(g).__name__, faces))
        elif isinstance(g, r3.Curve):
            if isinstance(g, (r3.PolylineCurve, r3.LineCurve)):
                cost = PREFETCH_MS_PER_POLYLINE
            elif isinstance(g, r3.PolyCurve):
                cost = PREFETCH_MS_PER_SEGMENT * max(1, int(g.SegmentCount))
            else:
                cost = PREFETCH_MS_PER_SEGMENT
            tasks.append((cost, "curve", i, type(g).__name__, 0))
    return tasks


def _prefetch_worker_count(cost_ms):
    """How many workers `cost_ms` of work is worth; 0 = do it here. The environment
    variable NARWHAL3D_OPEN_WORKERS forces a count (0 = never use workers)."""
    import os

    forced = os.environ.get("NARWHAL3D_OPEN_WORKERS")
    if forced is not None:
        try:
            return max(0, int(forced))
        except ValueError:
            pass
    n = min(PREFETCH_MAX_WORKERS, (os.cpu_count() or 1) - 1,
            int(cost_ms // PREFETCH_MS_PER_WORKER))
    return n if n >= 2 else 0


def _worker_python():
    """The Python interpreter to run workers with (Blender's own, which has rhino3dm),
    or None."""
    import os
    import sys

    exe = sys.executable or ""
    if os.path.basename(exe).lower().startswith("python") and os.path.isfile(exe):
        return exe
    return None


#: - a file smaller than this is opened without workers: each costs ~1.5 s of CPU to
#: start and read the file before the plan can even say whether it is needed.
PREFETCH_MIN_FILE_BYTES = 4 * 1024 * 1024
#: Conservative worker-memory estimate per input byte, plus memory always reserved for the app.
PREFETCH_WORKER_BYTES_PER_FILE_BYTE = 8
PREFETCH_MEMORY_RESERVE = 1536 * 1024 * 1024


def _memory_available():
    """Bytes this process may still allocate: MemAvailable, capped by any cgroup limit.

    Returns None when the available amount cannot be determined.
    """
    avail = None
    try:
        with open("/proc/meminfo") as fh:
            for line in fh:
                if line.startswith("MemAvailable:"):
                    avail = int(line.split()[1]) * 1024
                    break
    except (OSError, ValueError):
        pass
    try:
        with open("/proc/self/cgroup") as fh:
            rel = next((ln.split(":", 2)[2].strip() for ln in fh if ln.startswith("0::")), None)
        if rel:
            base = "/sys/fs/cgroup" + rel
            with open(base + "/memory.max") as fh:
                limit = fh.read().strip()
            if limit != "max":
                with open(base + "/memory.current") as fh:
                    used = int(fh.read().strip())
                room = int(limit) - used
                avail = room if avail is None else min(avail, room)
    except (OSError, ValueError, StopIteration):
        pass
    return avail


def start_open_workers(path):
    """Start an Open's worker processes BEFORE this process reads `path`, so their start-up
    and their own read of the file overlap Each waits on its stdin for its share of
    the plan (`prefetch_document`) and gets nothing to do if workers turn out not to be
    worth it. Returns a handle, or None (open serially). Pair with `cancel_open_workers`."""
    import os
    import subprocess
    import tempfile

    try:
        size = os.path.getsize(path)
    except OSError:
        return None
    forced = os.environ.get("NARWHAL3D_OPEN_WORKERS")
    if forced is not None:
        try:
            n = max(0, int(forced))
        except ValueError:
            n = 0
    else:
        n = (min(PREFETCH_MAX_WORKERS, (os.cpu_count() or 1) - 1)
             if size >= PREFETCH_MIN_FILE_BYTES else 0)
        room = _memory_available()
        if room is not None:
            each = max(256 * 1024 * 1024, PREFETCH_WORKER_BYTES_PER_FILE_BYTE * size)
            n = min(n, max(0, int((room - PREFETCH_MEMORY_RESERVE) // each)))
        if n < 2:
            n = 0
    exe = _worker_python()
    if n < 1 or exe is None:
        return None
    tmp = tempfile.mkdtemp(prefix="narwhal3d-open-")
    handle = {"procs": [], "tmp": tmp, "n": 0, "path": path}
    try:
        for w in range(n):
            out_path = os.path.join(tmp, f"out{w}.pkl")
            err_path = os.path.join(tmp, f"err{w}.txt")
            with open(err_path, "wb") as err:
                p = subprocess.Popen([exe, "-c", _WORKER_BOOT, _ADDON_DIR, path, out_path],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=err)
            handle["procs"].append((p, out_path, err_path))
    except Exception:  # noqa: BLE001
        cancel_open_workers(handle)
        return None
    handle["n"] = len(handle["procs"])
    return handle


def cancel_open_workers(handle):
    """Stop any worker still running and remove their scratch folder. Safe to call twice."""
    import shutil

    if not handle:
        return
    for p, _o, _e in handle.get("procs", ()):
        for pipe in (p.stdin, p.stdout):
            try:
                if pipe is not None and not pipe.closed:
                    pipe.close()
            except OSError:
                pass
        if p.poll() is None:
            p.kill()
        p.wait()
    handle["procs"] = []
    if handle.get("tmp"):
        shutil.rmtree(handle["tmp"], ignore_errors=True)
        handle["tmp"] = None


#: Estimated size (ms) of one chunk of work handed to a worker. Work is dealt
#: out a chunk at a time to whichever worker is free -- largest first -- because a fixed
#: split leaves the whole Open waiting on its slowest worker even when shares have similar
#: estimated cost. This process takes the smallest chunks and hands out more between them.
PREFETCH_CHUNK_MS = 150.0
#: Chunks queued at each worker at once, so it never waits for the next one
PREFETCH_IN_FLIGHT = 2
#: the line a worker prints when a chunk is written (anything else on stdout is ignored)
_DONE = b"NARWHAL3D-PREFETCH-DONE "


def _chunks(tasks, target_ms=PREFETCH_CHUNK_MS):
    """`tasks` as chunks of about `target_ms` estimated work, LARGEST first (an item bigger
    than that is a chunk of its own)."""
    out, cur, cost = [], [], 0.0
    for t in sorted(tasks, key=lambda t: -t[0]):
        if t[0] >= target_ms:
            out.append([t[1:]])
            continue
        cur.append(t[1:])
        cost += t[0]
        if cost >= target_ms:
            out.append(cur)
            cur, cost = [], 0.0
    if cur:
        out.append(cur)
    return out


def _run_chunks(handle, chunks, tolerance, local, timeout, meanwhile=()):
    """Deal `chunks` out to the workers -- `PREFETCH_IN_FLIGHT` at a time to each, so none
    waits for the next -- while this process runs the `meanwhile` steps and then does the
    SMALLEST chunks with `local(items)`, handing out more between them. Returns ``(worker
    outputs, local outputs, problems)``. A chunk whose worker dies goes back on the queue;
    whatever is unfinished at `timeout` is simply missing -- the caller then computes it as
    before."""
    import os
    import pickle
    import selectors
    import time

    deadline = time.monotonic() + timeout
    procs = handle["procs"]
    queue = list(range(len(chunks)))             # largest first
    busy = {k: [] for k in range(len(procs))}
    dead = set()
    bufs = {k: b"" for k in range(len(procs))}
    outs, mine, problems = [], [], []
    steps = list(meanwhile)
    sel = selectors.DefaultSelector()
    for k, (p, _o, _e) in enumerate(procs):
        os.set_blocking(p.stdout.fileno(), False)
        sel.register(p.stdout, selectors.EVENT_READ, k)

    def feed():
        for k in range(len(procs)):
            while k not in dead and queue and len(busy[k]) < PREFETCH_IN_FLIGHT:
                c = queue.pop(0)
                try:
                    procs[k][0].stdin.write(pickle.dumps(
                        {"id": c, "tolerance": tolerance, "items": chunks[c]},
                        protocol=pickle.HIGHEST_PROTOCOL))
                    procs[k][0].stdin.flush()
                    busy[k].append(c)
                except OSError:
                    queue.insert(0, c)
                    lost(k, "could not be sent work")

    def lost(k, why):
        if k in dead:
            return
        dead.add(k)
        if busy[k]:
            queue[:0] = busy[k]
            busy[k] = []
            try:
                with open(procs[k][2], "rb") as fh:
                    tail = fh.read()[-300:].decode("utf-8", "replace").strip()
            except OSError:
                tail = ""
            problems.append(f"a worker {why} ({tail})")

    def poll(wait):
        for key, _ev in sel.select(timeout=wait):
            k = key.data
            try:
                data = os.read(key.fileobj.fileno(), 65536)
            except BlockingIOError:
                continue
            if not data:                             # it exited or died
                sel.unregister(key.fileobj)
                lost(k, "died")
                continue
            bufs[k] += data
            while b"\n" in bufs[k]:
                line, bufs[k] = bufs[k].split(b"\n", 1)
                if not line.startswith(_DONE):
                    continue
                c = int(line[len(_DONE):])
                if c in busy[k]:
                    busy[k].remove(c)
                try:
                    with open(f"{procs[k][1]}.{c}", "rb") as fh:
                        outs.append(pickle.load(fh))
                except (OSError, pickle.UnpicklingError, EOFError) as e:
                    problems.append(f"chunk {c}: {e}")

    try:
        while time.monotonic() < deadline:
            feed()
            in_flight = any(busy.values())
            if not queue and not in_flight and not steps:
                break
            if steps:
                steps.pop(0)()
            elif queue:
                mine.append(local(chunks[queue.pop()]))    # the SMALLEST left
            else:
                poll(max(0.0, min(0.5, deadline - time.monotonic())))
                continue
            poll(0)
        unfinished = len(queue) + sum(len(b) for b in busy.values())
        if unfinished:
            problems.append(f"{unfinished} chunk(s) unfinished at the time limit")
    finally:
        sel.close()
    return outs, mine, problems


def prefetch_document(path, stat_before, objects, tolerance, workers, meanwhile=None):
    """Do the expensive per-object work of opening `path` in the `workers` started by
    `start_open_workers` (see the section comment), this process doing a share too.

    Returns ``{object index: ("ok", master) | ("declined", why)}`` for
    `adopt_brep(..., prebuilt=)`, and stores the display tessellations and curve points for
    `_master_bmesh`, `curve_display_bmesh`, `geometry_to_bmesh` and the overlay. Returns {}
    -- the serial path -- when workers are not worth it or not possible; `last_prefetch`
    says which. `meanwhile` -- zero-argument callables -- run here between handing out
    work. The workers are always finished or stopped when this returns.

    `stat_before` is ``os.stat(path)`` taken BEFORE the document was read.
    """
    import time

    t0 = time.perf_counter()
    clear_prefetch()
    _LAST_PREFETCH.clear()
    _LAST_PREFETCH.update(workers=0, seconds=0.0, masters=0, curves=0, why=None)
    try:
        occt = _occt()
        tasks = _prefetch_tasks(objects, with_solids=occt is not None)
        n = 0
        if workers and workers.get("n") and stat_before is not None:
            n = min(workers["n"], _prefetch_worker_count(sum(t[0] for t in tasks)))
        if not tasks or n < 1:
            _LAST_PREFETCH["why"] = ("serial: " + ("nothing to share" if not tasks else
                                                   "no workers" if not workers else
                                                   "too little work"))
            cancel_open_workers(workers)
            for step in meanwhile or ():
                step()
            return {}
        want = (stat_before.st_dev, stat_before.st_ino, stat_before.st_size,
                stat_before.st_mtime_ns)
        # only `n` of the started workers are worth using
        cancel_open_workers({"procs": workers["procs"][n:]})
        workers["procs"] = workers["procs"][:n]
        chunks = _chunks(tasks)
        outs, mine, problems = _run_chunks(
            workers, chunks, tolerance,
            lambda items: _prefetch_local(objects, items, tolerance, want),
            PREFETCH_TIMEOUT_S, meanwhile or ())
    except Exception as e:  # noqa: BLE001
        _LAST_PREFETCH["why"] = f"serial: the workers could not run ({e!r})"
        clear_prefetch()
        return {}
    finally:
        cancel_open_workers(workers)
    t_wait = time.perf_counter() - t0
    expect = {t[2]: t for t in tasks}
    prebuilt = {}
    _LAST_PREFETCH.update(chunks=len(chunks), local_chunks=len(mine),
                          local_seconds=round(sum(m["seconds"][1] for m in mine), 3))
    for out in mine + outs:
        if out.get("stat") != (want, want):
            problems.append("a worker read a different version of the file")
            continue
        for i, res in out["breps"].items():
            t = expect.get(i)
            verdict, payload, faces, tess, holes = res
            if t is None or t[1] != "brep" or faces != t[4]:
                continue
            if holes is not None:
                _PREFETCH_DECLINED.setdefault(holes[0], []).append(tuple(holes[1:]))
            if verdict == "declined":
                prebuilt[i] = ("declined", payload)
            elif verdict == "ok":
                try:
                    shape = (occt.shape_from_bytes(*payload)
                             if isinstance(payload, tuple) else payload)
                except Exception as e:  # noqa: BLE001
                    problems.append(f"object {i}: {e}")
                    continue
                prebuilt[i] = ("ok", shape)
                if tess is not None:
                    _PREFETCH_TESS[id(shape)] = (shape, tess[0], tess[1],
                                                 tess[2] if len(tess) > 2 else None)
        for i, res in out["curves"].items():
            t = expect.get(i)
            if res is None or t is None or t[1] != "curve":
                continue
            fp, disp, over = res
            if disp is not None:
                _PREFETCH_DISPLAY.setdefault(fp, []).append(disp)
            if over is not None:
                _PREFETCH_OVERLAY.setdefault(fp, []).append(over)
            _LAST_PREFETCH["curves"] += 1
    _LAST_PREFETCH.update(workers=n, seconds=time.perf_counter() - t0, waited=t_wait,
                          masters=sum(1 for v in prebuilt.values() if v[0] == "ok"),
                          why="; ".join(problems)[:500] or None)
    return prebuilt


def _prefetch_brep(geom, tolerance, serialise=True):
    """One solid's share: ``(verdict, payload, face count, tessellation, holes)``.

    `verdict`/`payload` are `adoption_outcome` (the master as bytes when `serialise`);
    `tessellation` is what `_master_bmesh` draws an adopted one from; `holes` is
    ``(fingerprint, verts, tris)`` -- what `geometry_to_bmesh` draws an UN-adopted brep
    with inner loops from -- else None."""
    occt = _occt()
    brep = geom if isinstance(geom, r3.Brep) else geom.ToBrep(False)
    faces = len(brep.Faces) if brep is not None else -1
    if occt is None:
        return ("skip", None, faces, None, None)
    verdict, payload = adoption_outcome(geom, tolerance)
    if verdict != "ok":
        return (verdict, payload, faces, None,
                _prefetch_declined_display(geom, tolerance, occt)
                if verdict == "declined" and payload else None)
    try:
        # tessellated BEFORE it is written, so the master arrives carrying the same
        # triangulation `_master_bmesh` would have left on it
        verts, tris, edges = display_tessellation(payload)
        tess = (_flat(verts), _flat(tris, "q"), _flat(edges, "q"))
    except Exception:  # noqa: BLE001
        tess = None                    # the app draws it the usual way (and fails alike)
    if serialise:
        payload = (occt.shape_to_bytes(payload), type(payload).__name__)
    return ("ok", payload, faces, tess, None)


def _prefetch_declined_display(geom, tolerance, occt):
    """Display tessellation of an un-adopted analytic Brep's exact trimmed shell."""
    try:
        if picture_frame(geom) is not None:
            return None
        shown = geom.ToBrep(True) if isinstance(geom, r3.Extrusion) else geom
        if not isinstance(shown, r3.Brep):
            return None
        fp = curve_fingerprint(geom)
        if fp is None:
            return None
        shape = occt.shape_from_brep_data(brep_data(shown),
                                          sew_tolerance=max(tolerance or 0.0, 1e-6))
        verts, tris, edges = display_tessellation(shape)
    except Exception:  # noqa: BLE001
        return None                    # the app tries itself (and fails alike)
    return (fp, _flat(verts), _flat(tris, "q"), _flat(edges, "q"))


def _prefetch_curve(geom, overlay):
    """One curve's share: ``(fingerprint, display points, overlay points)`` as flat arrays
    (None where not computed), or None. An Open asks for NO overlay points (see the
    section comment); `overlay=True` still computes them.

    The overlay sizes each smooth segment with `curve_display_segments` -- the SAME
    `_display_samples` the display points just ran on that segment whenever the two
    tolerances agree. Within this call, samples are remembered per segment serialization
    and tolerance so each combination is computed once. Without the overlay there is no
    repeated sampling, so per-segment fingerprints are skipped."""
    global _display_samples

    fp = curve_fingerprint(geom)
    if fp is None:
        return None
    if not overlay:
        try:
            disp = _flat(_curve_display_points(geom, display_tolerance(geom)))
        except Exception:  # noqa: BLE001
            disp = None                # the app computes it (and fails alike)
        return (fp, disp, None)
    real, memo = _display_samples, {}

    def remembered(curve, tolerance):
        key = curve_fingerprint(curve)
        if key is None:
            return real(curve, tolerance)
        key = (key, tolerance)
        hit = memo.get(key)
        if hit is None:
            hit = memo[key] = real(curve, tolerance)
        return hit

    _display_samples = remembered
    try:
        try:
            disp = _flat(_curve_display_points(geom, display_tolerance(geom)))
        except Exception:  # noqa: BLE001
            disp = None                # the app computes it (and fails alike)
        over = _flat(overlay_curve_points(geom)) if overlay else None
    finally:
        _display_samples = real
    return (fp, disp, over)


def _prefetch_local(objects, items, tolerance, stat):
    """THIS process's share, on the document's own objects (no file read, nothing
    serialised) -- the same result shape as a worker's `prefetch_compute`."""
    import time

    t0 = time.perf_counter()
    breps, curves = {}, {}
    for kind, i, tname, _faces in items:
        geom = objects[i]
        if type(geom).__name__ != tname:
            continue
        if kind == "brep":
            breps[i] = _prefetch_brep(geom, tolerance, serialise=False)
        else:
            curves[i] = _prefetch_curve(geom, False)
    return {"stat": (stat, stat), "breps": breps, "curves": curves,
            "seconds": (0.0, round(time.perf_counter() - t0, 3))}


def prefetch_compute(job, file3dm, stat):
    """A worker's whole share of an Open: `job` is ``{"tolerance", "items": [(kind, index,
    type name, face count),...]}``, `file3dm` the worker's own read of the file and `stat`
    ``(before, after)`` that read. Pure rhino3dm + OCCT -- no bpy."""
    import time

    t0 = time.perf_counter()
    objs = file3dm.Objects
    breps, curves = {}, {}
    for kind, i, tname, _faces in job["items"]:
        fobj = objs[i]
        geom = fobj.Geometry
        if type(geom).__name__ != tname:
            continue
        if kind == "brep":
            breps[i] = _prefetch_brep(geom, job["tolerance"])
        else:
            curves[i] = _prefetch_curve(geom, False)   # no overlay points (unused)
    return {"stat": stat, "breps": breps, "curves": curves,
            "seconds": (0.0, round(time.perf_counter() - t0, 3))}


def _prefetch_worker_main(path, out_path):
    """Entry point of a worker process (`_WORKER_BOOT`): load the kernel, read the file,
    then do each chunk it is sent on stdin -- writing ``<out_path>.<id>`` and printing
    `_DONE` id -- until it is sent None or stdin closes."""
    import os
    import pickle
    import sys

    _occt()
    before = _stat_key(path)
    f = r3.File3dm.Read(path)
    after = _stat_key(path)
    while True:
        try:
            job = pickle.load(sys.stdin.buffer)
        except EOFError:
            return
        if not job:
            return
        if f is None:
            raise OSError(f"could not read {path}")
        out = prefetch_compute(job, f, (before, after))
        target = f"{out_path}.{job['id']}"
        with open(target + ".part", "wb") as fh:
            pickle.dump(out, fh, protocol=pickle.HIGHEST_PROTOCOL)
        os.replace(target + ".part", target)
        sys.stdout.buffer.write(_DONE + str(job["id"]).encode() + b"\n")
        sys.stdout.buffer.flush()


# ---------------------------------------------------------------------------
# TEXT. Imported.3dm files can carry annotation text. rhino3dm provides the string,
# plane, and—through the object's
# DIMENSION STYLE -- the height and font, but no glyph outlines, so the glyphs come from
# Blender's font engine. Display only: the document keeps the Text object untouched,
# so it saves back exactly as it was read.
#
# Placement, from openNURBS' own bounding box for these objects: it spans plane
# Y from (origin - height x model-space scale) up to the origin, i.e. the plane origin
# is the TOP of the text. Help (the command behavior): "Model space scale... The text
# height... [is] multiplied by this number". left-aligned (rhino3dm does not
# expose the alignment), and when the named font is missing fontconfig's substitute is
# used (Arial -> Liberation Sans, metric-compatible).
# ---------------------------------------------------------------------------

#: str(DimensionStyle.Id) -> DimensionStyle of the open document (see note_document_styles)
_DIMSTYLES = {}
#: font family -> (blender font, cap height at size 1)
_FONT_CACHE = {}


def note_document_styles(file3dm):
    """Remember the open file's dimension styles: a Text's height and font live there."""
    _DIMSTYLES.clear()
    try:
        for i in range(len(file3dm.DimStyles)):
            ds = file3dm.DimStyles[i]
            _DIMSTYLES[str(ds.Id)] = ds
    except Exception:  # noqa: BLE001
        pass


def text_style(text):
    """The DimensionStyle `text` uses (its own, else the document's first, else default)."""
    ds = _DIMSTYLES.get(str(getattr(text, "DimensionStyleId", "")))
    if ds is None and _DIMSTYLES:
        ds = next(iter(_DIMSTYLES.values()))
    return ds if ds is not None else r3.DimensionStyle()


def text_layout(text):
    """``(string, origin, x_axis, y_axis, height, font_family)`` of an `r3.Text`, in world
    units -- `height` is the drawn cap height (text height x model-space scale)."""
    ds = text_style(text)
    h = float(text.GetTextHeight(ds)) * float(text.GetDimensionScale(ds) or 1.0)
    p = text.Plane
    fam = None
    try:
        font = text.GetFont(ds)
        fam = font.FamilyName or font.QuartetName
    except Exception:  # noqa: BLE001
        pass
    vec = lambda v: (float(v.X), float(v.Y), float(v.Z))  # noqa: E731
    body = (text.PlainText or "").replace("\r\n", "\n").replace("\r", "\n")
    return body, vec(p.Origin), vec(p.XAxis), vec(p.YAxis), h, fam or "Arial"


def _text_font(family):
    """(blender font or None, cap height at size 1) for `family`, cached."""
    hit = _FONT_CACHE.get(family)
    if hit is not None:
        return hit
    import bpy

    from . import native_platform

    # Rust platform_core reads the system font files directly (no `fc-match`). No
    # system font -> None, and Blender's built-in (packaged) font draws the text.
    font = None
    status, path = native_platform.font_path(family)
    if status == native_platform.OK:
        try:
            font = bpy.data.fonts.load(path, check_existing=True)
        except (OSError, RuntimeError):
            font = None
    cap = _glyph_top(font, "H") or 0.7
    _FONT_CACHE[family] = (font, cap)
    return font, cap


def _font_mesh(body, font, size):
    """Blender's filled glyph mesh for `body` as ``(verts, faces)`` in the font's own
    2-D frame (first baseline at y = 0)."""
    import bpy

    cu = bpy.data.curves.new("_narwhal_text", "FONT")
    try:
        cu.body = body
        if font is not None:
            cu.font = font
        cu.size = size
        ob = bpy.data.objects.new("_narwhal_text", cu)
        try:
            me = ob.to_mesh()
            verts = [tuple(v.co) for v in me.vertices]
            faces = [tuple(p.vertices) for p in me.polygons]
            ob.to_mesh_clear()
        finally:
            bpy.data.objects.remove(ob)
    finally:
        bpy.data.curves.remove(cu)
    return verts, faces


def _glyph_top(font, ch):
    try:
        verts, _faces = _font_mesh(ch, font, 1.0)
        return max(v[1] for v in verts) if verts else None
    except Exception:  # noqa: BLE001
        return None


def text_to_bmesh(text):
    """The glyphs of an `r3.Text`, filled, on its plane (see the TEXT note above)."""
    body, o, xa, ya, h, family = text_layout(text)
    bm = _new_bmesh()
    if not body.strip() or h <= 0.0:
        return bm
    font, cap = _text_font(family)
    verts, faces = _font_mesh(body, font, h / cap)
    # cap height h; the first line's cap TOP sits on the plane origin
    bv = [bm.verts.new(tuple(o[i] + x * xa[i] + (y - h) * ya[i] for i in range(3)))
          for x, y, _z in verts]
    for f in faces:
        try:
            bm.faces.new([bv[i] for i in f])
        except ValueError:
            pass
    # one flat face per glyph region instead of a triangle fan (cleaner in Wireframe)
    _dissolve_flat(bm, 1e-3)
    return bm


def _dissolve_flat(bm, angle):
    """``bmesh.ops.dissolve_limit(angle_limit=angle, verts=all, edges=all)``, or its step."""
    bm.step(OP_DISSOLVE_FLAT, dissolve_angle=float(angle))


def _has_holes(brep):
    """True when any face of `brep` has an inner loop."""
    try:
        return any(len(brep.Faces[i].Loops) > 1 for i in range(len(brep.Faces)))
    except Exception:  # noqa: BLE001
        return False


def _faces_are_mesh_facets(brep):
    """True when every face could be ONE mesh facet: a single loop of 3 or 4 trims.

    ``looks_tessellated`` measures planarity, but a modeled polysurface can be mostly
    planar without being a mesh. Complex extrusions may contain many planar faces, polygonal
    caps, and numerous holes. A brep made from a mesh (``Brep.CreateFromMesh``) has one face
    per facet, so no
    face of it has a hole or more than four sides; any face that does proves the brep was
    modelled, not tessellated. Both conditions must hold to decline.
    """
    try:
        for i in range(len(brep.Faces)):
            loops = brep.Faces[i].Loops
            if len(loops) != 1 or len(loops[0].Trims) > 4:
                return False
    except Exception:  # noqa: BLE001
        return True                      # unreadable: keep the conservative answer
    return True


#: Vertices closer than this (per axis) are merged when welding a display mesh.
#: Tight enough never to merge two genuinely distinct corners, loose enough to catch the
#: duplicates OCCT emits on a shared edge, which it computes per-face.
PROXY_WELD_TOL = 1e-7


def _weld_tessellation(verts, tris):
    """Merge coincident vertices in a raw tessellation. Returns ``(verts, tris)``.

    WHY THIS IS NECESSARY, OCCT triangulates each FACE independently, so every
    vertex along a shared edge appears once per adjoining face. Feeding that straight to
    `r3.Brep.CreateFromMesh` worked for a 264-triangle union and returned **None** for a
    785-triangle one -- the failure the original `_proxy_from_occt` hit on the first
    boolean-of-a-boolean it was asked to draw. bridge's own boolean notes already recorded
    that duplicate vertices break `CreateFromMesh`; the proxy builder simply did not weld.

    Welding also makes SMOOTH SHADING work: normals can only be averaged across a join if
    the two faces actually share the vertex, which is the same reason `_weld_shading`
    exists for the mesh route.

    Pure Rust (`native/pure_core/src/weld.rs` via `native_pure.weld_with_remap`) --
    `bmesh` would drag `bpy` into a path that probes and tests exercise without a
    Blender window.
    """
    out_verts, out_tris, _remap = _weld_with_remap(verts, tris)
    return out_verts, out_tris


def _weld_tessellation_edges(verts, tris, edges):
    """`_weld_tessellation` that also carries the REAL-edge vertex pairs
    (`occt_backend.tessellate_with_edges`) through the weld. Returns
    ``(verts, tris, edges)``."""
    out_verts, out_tris, remap = _weld_with_remap(verts, tris)
    out_edges = sorted({(min(remap[a], remap[b]), max(remap[a], remap[b]))
                        for a, b in edges if remap[a] != remap[b]})
    return out_verts, out_tris, out_edges


def _weld_with_remap(verts, tris):
    try:
        from . import native_pure
    except ImportError:
        import native_pure
    return native_pure.weld_with_remap(verts, tris, PROXY_WELD_TOL)


#: what the last `_proxy_from_occt` put in the document -- "exact" (the real
#: polysurface, via openNURBS) or "triangulated" (the old display proxy) -- and why.
_LAST_DOC_FORM = [None, None]


def last_document_form():
    """``("exact" | "triangulated", reason_or_None)`` for the last OCCT result stored."""
    return tuple(_LAST_DOC_FORM)


def _onbrep():
    try:
        from .kernel import onbrep
    except ImportError:
        from kernel import onbrep
    return onbrep


def occt_backed(shape, recipe):
    """the document object for an OCCT `shape` built from `recipe`, with the master
    registered and the recipe recorded. The object is the exact polysurface, else the
    triangulated stand-in -- marked, so saving says so."""
    k = _kernel()
    proxy = _proxy_from_occt(shape)
    if not k.record_recipe(proxy, recipe):
        raise ProxyBuildError("could not persist the exact geometry recipe")
    k.register_master(proxy, shape)
    return proxy


def sweep1_parallel(rail, sections, parameters, *, axis, across, reverse=None,
                    tolerance=1e-7):
    """OURS bounded parallel-section interpolation, NOT Sweep1 Freeform/Roadlike.

    Accept rhino3dm curves, explicit ordered stations and a fixed axis/across frame.
    The existing ``curve_recipe`` conversion preserves curve types and weights; typed
    arcs/circles, polylines and polycurves are NOT implicitly refit into this backend's
    single-span NURBS contract. See docs/surfacing/SWEEP1_PARALLEL.md for all bounds.

    Return a NEW exact open Brep with registered OCCT master and replay recipe, without
    adding a document object. Raise KernelError on refusal, including missing native
    capability or exact document writer. No Freeform, Python-geometry or mesh fallback.
    Python here only adapts rhino3dm/OCP handles; Rust owns the numerical construction.
    """
    from . import surfacing_backend

    k = _kernel()
    if not isinstance(sections, (list, tuple)) or not 2 <= len(sections) <= 4:
        raise k.KernelError("parallel-section sweep supports two to four sections")

    def convert(curve, label):
        if not isinstance(curve, r3.Curve) or not curve.IsValid:
            raise k.KernelError(f"{label}: expected a valid rhino3dm curve")
        if curve.IsClosed or curve.IsPeriodic:
            raise k.KernelError(f"{label}: closed/periodic curves and seam shifts are unsupported")
        recipe = curve_recipe(curve)
        if recipe is None or recipe.get("ctype") != "nurbs":
            kind = type(curve).__name__ if recipe is None else recipe.get("ctype")
            raise k.KernelError(f"{label}: unsupported profile type {kind}; "
                                "parallel-section sweep requires single-span NURBS; no implicit refit")
        return recipe

    result = surfacing_backend.sweep1_parallel(
        convert(rail, "rail"),
        [convert(section, f"section {i + 1}") for i, section in enumerate(sections)],
        parameters, axis=axis, across=across, reverse=reverse, tolerance=tolerance)
    # Deliberately use the exact writer rather than _proxy_from_occt: that general
    # adapter permits a marked display proxy, but this bounded API promises an exact
    # document face too. Persist everything before publishing the master binding.
    proxy = _onbrep().exact_brep(result.shape, _occt())
    if proxy is None:
        raise k.KernelError("parallel-section sweep exact document conversion failed: "
                            f"{_onbrep().last_error()}; no approximate fallback")
    if not proxy.IsValid or len(proxy.Faces) != 1 or proxy.IsSolid:
        raise k.KernelError("parallel-section sweep requires one valid exact open document face")
    if not proxy.SetUserString(k.DOCUMENT_FORM_KEY, "exact") or not k.record_recipe(proxy, result.recipe):
        raise k.KernelError("parallel-section sweep could not persist its exact recipe")
    k.register_master(proxy, result.shape)
    return proxy


def _freeform_source_hash(curve):
    """Fingerprint an accepted API object, using preparation's serialization format.

    Python handles rhino3dm serialization/identity only; no geometry computation.
    """
    import hashlib
    import json

    text = json.dumps(curve.Encode(), sort_keys=True, separators=(",", ":"), allow_nan=False)
    if len(text) > 16 * 1024 * 1024:
        raise _kernel().KernelError("Freeform source snapshot exceeds 16 MiB")
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def sweep1_freeform_from_sources(rail, sections, *, source_ids, resolve_sources,
                                 station_points=None, reverse=None, tolerance=1e-7):
    """Publish one exact bounded Freeform face, without inserting a document object.

    OURS tolerance-fitted moving frame, not arbitrary-profile sweep parity. Python
    orchestrates existing Rust/OCCT preparation, exact writer and master APIs only.
    The resolver must check live command/document authorization as well as UUIDs.
    """
    from . import surfacing_backend

    k = _kernel()
    prepared = surfacing_backend.prepare_freeform(
        rail, sections, source_ids=source_ids, station_points=station_points,
        reverse=reverse, tolerance=tolerance)
    result = surfacing_backend.build_prepared_freeform(prepared, resolve_sources=resolve_sources)
    proxy = _onbrep().exact_brep(result.shape, _occt())
    if proxy is None:
        raise k.KernelError("Freeform exact document conversion failed; no approximate fallback")
    if not proxy.IsValid or len(proxy.Faces) != 1 or proxy.IsSolid:
        raise k.KernelError("Freeform requires one valid exact open document face")
    if not proxy.SetUserString(k.DOCUMENT_FORM_KEY, "exact") or not k.record_recipe(proxy, result.recipe):
        raise k.KernelError("Freeform could not persist its exact recipe")
    surfacing_backend.validate_prepared_sources(prepared, *resolve_sources())
    key = None
    try:
        key = k.register_master(proxy, result.shape)
        if k.master_of(proxy) is not result.shape or k.honesty_problem(proxy):
            raise k.KernelError("Freeform exact master registration failed")
        surfacing_backend.validate_prepared_sources(prepared, *resolve_sources())
        return proxy
    except Exception:
        k.discard_master_binding(key or k.master_key_of(proxy), result.shape)
        raise


def refit_rail_curve(rail, tolerance):
    """Refit a sweep rail curve to a cubic NURBS curve within ``tolerance``.

    Python owns only host rhino3dm glue (measuring arc length and invoking
    ``rebuild.rebuild_curve``). Initial point budget, convergence checks,
    doubling progression, and cap refusal live in Rust (``native_sweep_options``),
    which caps the progression at ``MAX_REFIT_POINTS`` (128) and raises if
    unconverged. Python also enforces a defensive ``max_iters`` upper bound so a
    stale or ABI-mismatched library can never hang the UI.
    """
    from . import arclength, native_sweep_options, rebuild

    tol = float(tolerance)
    rail_len = float(arclength.length_of(rail))
    pts = native_sweep_options.refit_initial_point_count(rail_len, tol)
    max_iters = 16
    for _ in range(max_iters):
        fitted, report = rebuild.rebuild_curve(rail, pts, degree=3)
        dev = float(report.get("deviation", math.inf))
        next_pts = native_sweep_options.refit_step(pts, dev, tol)
        if next_pts == 0:
            return fitted
        pts = next_pts
    raise RuntimeError("RefitRail/RefitRails exceeded maximum refit iterations")


def record_exact_recipe(geom, tolerance=1e-6):
    """give an EXACT rhino3dm surface/polysurface (a Loose or Smooth loft, a Sweep2) a
    recipe that rebuilds it BIT-FOR-BIT -- its own faces (`brep_data`, kind ``brep_data``)
    -- and register the OCCT master built from it. The document object is unchanged.
    Returns True when the master was built; False (and the reason in `last_occt_decline`)
    when OCCT could not take it, in which case nothing is recorded."""
    occt = _occt()
    if occt is None or not isinstance(geom, r3.Brep):
        return False
    k = _kernel()
    data = brep_data(geom)
    try:
        shape = occt.shape_from_brep_data(data, sew_tolerance=tolerance)
    except Exception as e:  # noqa: BLE001
        _decline(f"{type(e).__name__}: {e}")
        return False
    if not k.record_recipe(geom, {"kind": "brep_data", "data": data, "tolerance": tolerance}):
        _decline("record_recipe refused")
        return False
    _decline(None)
    k.register_master(geom, shape)
    geom.SetUserString(k.DOCUMENT_FORM_KEY, "exact")
    return True


def _proxy_from_occt(shape):
    """The DOCUMENT object for an OCCT shape: its EXACT brep when possible, else a
    triangulated stand-in. The OCCT shape is registered as the master either way.

    rhino3dm cannot construct a multi-face brep, so this used to ALWAYS return
    triangles -- and that is what reached the.3dm (box-union-cylinder saved as
    100 planar triangles; real the reference CAD application opened a faceted polysurface). Now the openNURBS helper
    (`kernel/onbrep.py`) builds the real polysurface from the master and rhino3dm decodes it,
    so the FILE holds exact NURBS faces with their trims. When the helper is not available
    the triangulated proxy is used as before, and `last_document_form` says so. The
    display never reads this object for master-backed geometry -- `geometry_to_bmesh`
    tessellates the MASTER -- so both forms draw identically.
    """
    occt = _occt()
    k = _kernel()
    exact = _onbrep().exact_brep(shape, occt)
    if exact is not None:
        _LAST_DOC_FORM[:] = ["exact", None]
        exact.SetUserString(k.DOCUMENT_FORM_KEY, "exact")
        return exact

    _LAST_DOC_FORM[:] = ["triangulated", _onbrep().last_error()]
    # MARK it, so saving reports it every time and `describe` says "faceted in the
    # file" -- a small planar union triangulates to < 24 faces and `looks_tessellated` alone
    # would call it exact.
    proxy = _triangulated_proxy(shape)
    proxy.SetUserString(k.DOCUMENT_FORM_KEY, "triangulated")
    return proxy


def _triangulated_proxy(shape):
    """A triangulated `r3.Brep` that DRAWS an OCCT shape -- the pre-document form, and
    still the fallback. The same thing the reference CAD application's render mesh is; never the geometry."""
    occt = _occt()
    verts, tris = _weld_tessellation(*occt.tessellate(shape))
    mesh = r3.Mesh()
    for v in verts:
        mesh.Vertices.Add(v[0], v[1], v[2])
    for t in tris:
        mesh.Faces.AddFace(int(t[0]), int(t[1]), int(t[2]))
    brep = r3.Brep.CreateFromMesh(mesh, False)
    if brep is None or len(brep.Faces) == 0:
        raise ProxyBuildError(
            f"Brep.CreateFromMesh refused a welded {len(verts)}-vertex "
            f"{len(tris)}-triangle display mesh")
    return brep


#: Our names for the three booleans -> the kernel backend's names. `commands.py` and
#: Blender both say INTERSECT; OCCT says INTERSECTION.
_OCCT_OPS = {"UNION": "UNION", "DIFFERENCE": "DIFFERENCE", "INTERSECT": "INTERSECTION"}

#: Why the last OCCT boolean declined, or None if it succeeded. See `_decline`.
_LAST_OCCT_DECLINE = [None]


def _decline(reason):
    """Record why the analytic route declined, so the fallback is explicable."""
    _LAST_OCCT_DECLINE[0] = reason


def last_occt_decline():
    """Why the most recent exact (OCCT) operation declined, or None if it succeeded.

    Exists because a SILENT fallback is how the faceted-boolean defect survived: the
    result looked like a solid, nothing complained, and the facets only showed up at
    export. A declined boolean now raises `ExactBooleanRefused` carrying this reason.
    """
    return _LAST_OCCT_DECLINE[0]


_IDENTITY16 = [1.0, 0.0, 0.0, 0.0,
               0.0, 1.0, 0.0, 0.0,
               0.0, 0.0, 1.0, 0.0,
               0.0, 0.0, 0.0, 1.0]


def _mat_mul(a, b):
    """Row-major 4x4 ``a @ b`` as a flat 16-list."""
    return _native_preview().compose_affine16(a, b)


class NonUniformTransformError(ValueError):
    """A non-uniform scale/shear that could not be applied EXACTLY: the object is
    left unchanged rather than given a wrong shape."""


def _occt_is_similarity(matrix):
    occt = _occt()
    if occt is not None:
        return occt.is_similarity(matrix)
    return _native_preview().is_similarity_affine16(matrix)


#: user strings that describe the OLD representation and must not ride onto the new one
_REPRESENTATION_KEYS = ("Narwhal3D:KernelShape", "Narwhal3D:Representation",
                        "Narwhal3D:DocumentForm", "Narwhal3D:Recipe")


def _transform_local_move_recipe(recipe, matrix, occt):
    """Affine-transform a local-move tree by replaying it, never GTransforming its result."""
    effective = _mat_mul(matrix, recipe.get("xform") or _IDENTITY16)
    parent_recipe = recipe.get("a")
    if not isinstance(parent_recipe, dict):
        raise ValueError("the local-move recipe has no exact parent")
    if parent_recipe.get("kind") == "local_move":
        transformed_parent, parent_shape = _transform_local_move_recipe(
            parent_recipe, effective, occt)
    else:
        transformed_parent = dict(parent_recipe)
        transformed_parent["xform"] = _mat_mul(
            effective, parent_recipe.get("xform") or _IDENTITY16)
        parent_shape = occt.from_recipe(transformed_parent)

    component = recipe.get("component")
    index = int(recipe.get("index"))
    vector = _matrix_vector(effective, recipe.get("vector") or ())
    target = occt.local_subobject_signature(parent_shape, component, index)
    updated = dict(recipe)
    updated.pop("xform", None)
    updated.update(a=transformed_parent, vector=list(vector), target=target)

    native = _native_geometry()
    result = None
    if native is not None:
        kinds = {"face": 1, "edge": 2, "vertex": 3}
        result = native.move_component(
            parent_shape, lambda: occt.shape_to_bytes(parent_shape, triangles=False),
            kinds[component], index, vector, live=False)
    if result is not None and result.ok:
        shape = occt.shape_from_bytes(result.data)
    elif result is not None and not result.unavailable:
        raise ValueError(result.detail or
                         f"native local move failed ({result.status}, "
                         f"{result.refusal_reason})")
    else:
        raise ValueError(_native_move_unavailable(result))
    return updated, shape


def _transform_nonuniform(geom, matrix):
    """`geom` under a non-similarity, as a NEW exact document object."""
    occt = _occt()
    if occt is None:
        raise NonUniformTransformError(
            "a non-uniform scale of a surface or solid needs the OCCT kernel, which is not "
            "installed -- the object was left unchanged")
    k = _kernel()
    shape, recipe = _occt_operand(geom), k.recipe_of(geom)
    try:
        if shape is None or not recipe:
            work = geom if isinstance(geom, r3.Brep) else geom.ToBrep(False)
            if work is not None:
                # Build a candidate only: record_exact_recipe(work) would publish a
                # master and modify the ORIGINAL even when the later transform fails.
                data = brep_data(work)
                shape = occt.shape_from_brep_data(data, sew_tolerance=1e-6)
                recipe = {"kind": "brep_data", "data": data, "tolerance": 1e-6}
        if shape is None or not recipe:
            raise ValueError("this object has no exact shape")
        if not occt.is_valid(shape):
            raise ValueError("the original shape is invalid")
        kind = shape.ShapeType().name
        requires_solid = occt.solid_count(shape) > 0 or kind in ("TopAbs_SOLID", "TopAbs_COMPSOLID")
        if requires_solid:
            if not occt.is_airtight(shape):
                raise ValueError("the original is not one valid airtight solid")
        elif kind not in ("TopAbs_FACE", "TopAbs_SHELL"):
            raise ValueError("the original is neither a solid nor a face/shell")
        if recipe.get("kind") == "local_move":
            updated, moved = _transform_local_move_recipe(recipe, matrix, occt)
        else:
            moved = occt.transform(shape, matrix)
            updated = dict(recipe)
            updated["xform"] = _mat_mul(matrix, recipe.get("xform") or _IDENTITY16)
        if requires_solid:
            if not occt.is_airtight(moved):
                raise ValueError("the transformed result is not one valid airtight solid")
        elif (not occt.is_valid(moved) or moved.ShapeType() != shape.ShapeType()
              or occt.solid_count(moved) != 0
              or occt.face_count(moved) != occt.face_count(shape)
              or len(occt._unique_edges(moved)) != len(occt._unique_edges(shape))
              or len(occt._unique_vertices(moved)) != len(occt._unique_vertices(shape))):
            raise ValueError("the transformed face/shell is invalid or changed topological kind")
        new = occt_backed(moved, updated)
    except Exception as e:  # noqa: BLE001
        raise NonUniformTransformError(f"the non-uniform scale failed ({e}) -- the object "
                                       f"was left unchanged") from e
    getter = getattr(geom, "GetUserStrings", None)
    if callable(getter):
        try:
            for key, value in getter() or ():
                if key not in _REPRESENTATION_KEYS:
                    new.SetUserString(key, value)
        except Exception:  # noqa: BLE001
            pass
    frame = picture_frame(geom)
    if frame is not None:
        rows = [matrix[r * 4:(r + 1) * 4] for r in range(4)]
        pic = _picture()
        new.SetUserString(pic.KEY, pic.frame_to_json(pic.transform_frame(frame, rows)))
    return new


def _planar_similarity(geom, matrix):
    """The similarity equal to `matrix` on the one plane holding every face of `geom`'s
    EXACT shape, or None (not exact, a solid, not one plane, or `matrix` reshapes it).

    Measured on a 133-object model: a flat face scaled 0.718 along its own normal took
    the GTransform route (NURBS rebuild + validity + new proxy, ~110 ms) to end up
    exactly where it started. The plane comes from the exact OCCT faces, never the
    display proxy; the matrix math is Rust (`planar_similarity_affine16`).
    """
    occt = _occt()
    if occt is None:
        return None
    try:
        shape = _occt_operand(geom)
        if shape is None or occt.solid_count(shape) > 0:
            return None
        faces = occt.unique_faces(shape)
        if not faces or len(faces) > 512:
            return None
        planes = [occt.face_plane(f) for f in faces]
        if any(p is None for p in planes):
            return None
        o0, n0 = planes[0][0], planes[0][3]
        ln = math.sqrt(sum(c * c for c in n0))
        n0 = [c / ln for c in n0]
        for o, _x, _y, n in planes[1:]:
            ln = math.sqrt(sum(c * c for c in n))
            cr = (n0[1] * n[2] - n0[2] * n[1], n0[2] * n[0] - n0[0] * n[2],
                  n0[0] * n[1] - n0[1] * n[0])
            if max(abs(c) for c in cr) > 1e-12 * ln:
                return None
            if abs(sum(n0[i] * (o[i] - o0[i]) for i in range(3))) > 1e-9:
                return None
        return _native_preview().planar_similarity_affine16(matrix, o0, n0)
    except Exception:  # noqa: BLE001 -- any doubt keeps the general exact route
        return None


def transform_geometry(geom, xform):
    """Move `geom` AND everything that must move with it. Use this, never `.Transform`.

    Boolean results pair an OCCT master with a display proxy. A bare
    ``fobj.Geometry.Transform(xform)`` moves only the proxy, silently leaving the master
    and construction recipe behind:

      1. Move a unioned solid 100 units: the viewport showed it at x=102 while the master
         stayed at x=2. A STEP export would have sent a machine shop the WRONG POSITION.
      2. A primitive's recorded RECIPE did not move either, so rebuilding it put it back at
         its original place.
      3. Worst: ``box MINUS a cylinder moved 20 units AWAY`` returned 7 faces
         {PLANE: 6, CYLINDER: 1}, volume 35.7257 -- it DRILLED A HOLE the user never asked
         for, where the right answer was the untouched box at 64.0. Plausible-looking and
         completely wrong.

    So all three representations move together here:

    * the **proxy** (or the plain brep/curve), by `rhino3dm`;
    * the **master**, by OCCT, and re-registered under a FRESH key. Fresh, not in place,
      because `Duplicate` copies user strings: a COPIED proxy shares its original's master
      id, and mutating that entry would silently corrupt the original object too. OCCT
      transforms return a new shape, so the two never alias.
    * the **recipe**, by composing ``xform @ recipe_xform`` -- the recipe is "build it
      canonically, then apply this matrix", so a later move simply pre-multiplies.

    Returns the geometry the document must now hold -- `geom` itself, EXCEPT for a
    non-uniform scale or shear of a surface/solid (below), where it is a NEW object
    the caller must put in place of the old one (`NarwhalModel.replace_geometry`).

    rhino3dm's ``Brep.Transform`` cannot reliably apply a non-similarity to
    surfaces of revolution -- a cylinder scaled (2,1,1) came back `IsValid False` and still
    CIRCULAR (+-6 in X and Y); a sphere reported valid and was equally wrong. And the OCCT
    side projected the matrix onto a uniform scale. So under a non-similarity a brep is
    rebuilt from its exact OCCT shape (master, recipe, or its own faces), transformed by
    `occt_backend.transform` (now `gp_GTrsf` for these), as a fresh exact document object.
    Raises `NonUniformTransformError` -- never returns a wrong solid -- when it cannot.
    """
    k = _kernel()
    matrix = _xform_matrix(xform)

    if isinstance(geom, (r3.Brep, r3.Extrusion)) and not _occt_is_similarity(matrix):
        # A planar surface needs only what `matrix` does to its OWN plane. When that is a
        # similarity (a flat part scaled along its normal), the equivalent similarity puts
        # every point exactly where `matrix` would, without a GTransform rebuild.
        planar = _planar_similarity(geom, matrix)
        if planar is None:
            return _transform_nonuniform(geom, matrix)
        matrix = planar
        xform = r3.Transform(1.0)
        for i, v in enumerate(planar):
            setattr(xform, f"M{i // 4}{i % 4}", float(v))

    master = k.master_of(geom)
    recipe = k.recipe_of(geom)
    frame = picture_frame(geom)
    transformed_frame = None
    if frame is not None:
        rows = [matrix[r * 4:(r + 1) * 4] for r in range(4)]
        pic = _picture()
        transformed_frame = (pic.KEY, pic.frame_to_json(pic.transform_frame(frame, rows)))

    geom.Transform(xform)

    if master is not None:
        occt = _occt()
        if occt is not None:
            try:
                moved = occt.transform(master, matrix)
                k.register_master(geom, moved)
            except Exception:  # noqa: BLE001
                # If the master cannot follow, the proxy must NOT keep claiming one --
                # a stale master is the exact failure this function exists to stop.
                k.drop_master(geom)
            else:
                # display only: the moved mesh of a rigid move, never the geometry
                _carry_display_tessellation(master, moved, matrix)
        else:
            k.drop_master(geom)

    # EVERY recipe records the move, not only those that already carried an `xform`.
    #
    # This used to be `if recipe and recipe.get("xform")`. Primitive recipes carry an xform, so
    # moving a cylinder worked; but boolean, fillet, chamfer, cap and pipe recipes are built
    # without one, so moving THEM updated the master in memory and left the recipe behind.
    # a unioned solid moved +100 in X, saved, and reopened in a fresh process came
    # back with its proxy at x = 100..104 and its MASTER rebuilt at centroid x = 2 -- the part a
    # machine shop receives, silently back where it started.
    #
    # `occt_backend.from_recipe` already applies `xform` after building ANY kind, so composing
    # onto identity here is all a compound recipe needs: rebuild the boolean from its operands
    # where they were, then apply the move.
    if recipe:
        updated = dict(recipe)
        updated["xform"] = _mat_mul(matrix, recipe.get("xform") or _IDENTITY16)
        k.record_recipe(geom, updated)

    # a Picture's image FRAME moves with it, or the texture would slide off the
    # surface (UVs are solved against the stored frame, not the surface's own domain).
    if transformed_frame is not None:
        geom.SetUserString(*transformed_frame)
    return geom


class ReverseGeometryError(ValueError):
    """Geometry that cannot be reversed/flipped honestly (closed solid, missing kernel, etc.)."""


def reverse_geometry(geom):
    """Reverse/flip `geom` AND its OCCT master and recipe together. Use this, never bare
    `Brep.Flip` / `Curve.Reverse` on master-bearing geometry.

    * Closed solids are refused by name (an inward-normal solid is not manufacturable).
    * Plain open surfaces and curves (no OCCT master) reverse in place and return `geom`
      (wrapping any recorded recipe in a `reverse` node).
    * Master-bearing open surfaces/polysurfaces reverse the exact OCCT master natively
      (`occt_backend.reverse`), rebuild the proxy from the reversed master, wrap the recipe
      in `{"kind": "reverse", "a": recipe}`, and register the reversed master under a FRESH
      key (so a copy never aliases the original's master). Returns a NEW `r3.Brep`.
    * Master-bearing curves reverse the exact OCCT master natively (`Geom_Curve::Reversed`),
      duplicate and reverse the proxy curve, wrap the recipe in `reverse`, and register the
      reversed master under a fresh key. Returns a NEW `r3.Curve`.
    """
    k = _kernel()
    master = k.master_of(geom)
    recipe = k.recipe_of(geom)

    if isinstance(geom, r3.Brep) and geom.IsSolid:
        raise ReverseGeometryError(
            "is a closed solid -- closed solids cannot be flipped inward")

    if master is None:
        if isinstance(geom, r3.Curve):
            geom.Reverse()
            return geom
        if isinstance(geom, r3.Brep):
            geom.Flip()
            if recipe:
                k.record_recipe(geom, {"kind": "reverse", "a": recipe})
            return geom
        raise ReverseGeometryError(
            "is neither a curve nor a polysurface/solid -- Flip/Reverse does not apply")

    if not isinstance(geom, (r3.Curve, r3.Brep)):
        raise ReverseGeometryError(
            "is neither a curve nor a polysurface/solid -- Flip/Reverse does not apply")

    occt = _occt()
    if occt is None or not k._is_occt_shape(master):
        raise ReverseGeometryError(
            "has an analytic master; Flip/Reverse of it is not implemented yet -- "
            "flipping the display proxy alone would leave the master unflipped")

    try:
        reversed_master = occt.reverse(master)
    except k.KernelError as exc:
        raise ReverseGeometryError(str(exc)) from exc

    updated_recipe = {"kind": "reverse", "a": recipe} if recipe else None

    if isinstance(geom, r3.Brep):
        new_geom = _proxy_from_occt(reversed_master)
        if updated_recipe is not None and not k.record_recipe(new_geom, updated_recipe):
            raise ReverseGeometryError("could not persist the exact reverse recipe")
        k.register_master(new_geom, reversed_master)
        getter = getattr(geom, "GetUserStrings", None)
        if callable(getter):
            for key, value in getter() or ():
                if key not in _REPRESENTATION_KEYS:
                    new_geom.SetUserString(key, value)
        return new_geom

    # Master-bearing curve: duplicate proxy so the original is never partially mutated,
    # reverse the proxy curve, record the reverse recipe, and bind a fresh master key.
    new_curve = geom.Duplicate()
    new_curve.Reverse()
    if updated_recipe is not None and not k.record_recipe(new_curve, updated_recipe):
        raise ReverseGeometryError("could not persist the exact reverse recipe")
    k.register_master(new_curve, reversed_master)
    return new_curve


# ---------------------------------------------------------------------------
# ProjectToCPlane -- exact affine document geometry
# ---------------------------------------------------------------------------

def project_to_cplane_geometry(geom, plane):
    """Project supported document geometry orthogonally onto ``plane``.

    (`the command behavior`): the reference CAD application projects every control point and keeps
    the same control-point structure.  Projection onto a plane is affine, so this is
    exact for points, curves and NURBS surfaces; meshes retain their vertex/face
    topology.  The input is always duplicated.

    A singular transform makes a ``Brep`` invalid and an ``Extrusion`` rejects the
    transform in rhino3dm 8.35.0.  Those types are therefore refused by name rather
    than flattening a display mesh, dropping trims, or pretending a collapsed solid
    is manufacturable.
    """
    project = _sibling("project")
    label = type(geom).__name__

    try:
        if isinstance(geom, r3.Point):
            xyz = project.project_point(geom.Location, plane)
            return r3.Point(r3.Point3d(*xyz)), "Projected point to the construction plane."
        if isinstance(geom, r3.Brep):
            frame = picture_frame(geom)
            if frame is not None:
                try:
                    origin, u, v = _picture_frame_components(frame)
                except ValueError as exc:
                    return None, f"Picture: invalid stored frame -- {exc}"
                projected_origin = project.project_point(origin, plane)
                projected_u_point = project.project_point(
                    tuple(origin[i] + u[i] for i in range(3)), plane)
                projected_v_point = project.project_point(
                    tuple(origin[i] + v[i] for i in range(3)), plane)
                projected_frame = dict(frame)
                projected_frame["origin"] = list(projected_origin)
                projected_frame["u"] = [projected_u_point[i] - projected_origin[i]
                                          for i in range(3)]
                projected_frame["v"] = [projected_v_point[i] - projected_origin[i]
                                          for i in range(3)]
                try:
                    _picture_frame_components(projected_frame)
                except ValueError:
                    return None, ("Picture: projection is edge-on and collapses its "
                                  "frame to a line")
                return make_picture(projected_frame), \
                    "Projected Picture to the construction plane."
        if isinstance(geom, r3.Point3d):
            xyz = project.project_point(geom, plane)
            return r3.Point3d(*xyz), "Projected point to the construction plane."
        if isinstance(geom, r3.Curve):
            out = project.project_curve(geom, plane)
            return out, "Projected curve to the construction plane."
        if isinstance(geom, r3.NurbsSurface):
            out = geom.Duplicate()
            if out is None:
                return None, f"{label}: projection did not produce a valid surface"
            out = transform_geometry(out, project.projection_transform(plane))
            if not out.IsValid:
                return None, f"{label}: projection did not produce a valid surface"
            return out, "Projected NURBS surface to the construction plane."
        if isinstance(geom, r3.Mesh):
            out = geom.Duplicate()
            if out is None:
                return None, f"{label}: projection did not produce a valid mesh"
            out = transform_geometry(out, project.projection_transform(plane))
            if not out.IsValid:
                return None, f"{label}: projection did not produce a valid mesh"
            return out, "Projected mesh to the construction plane."
    except ValueError as exc:
        return None, f"{label}: {exc}"

    if isinstance(geom, r3.Brep):
        reason = "a singular projection invalidates its trims or solid topology"
    elif isinstance(geom, r3.Extrusion):
        reason = "rhino3dm rejects a singular transform of an extrusion"
    elif isinstance(geom, r3.Surface):
        reason = "only NurbsSurface control structure has been proved preserved"
    else:
        reason = "this document geometry type has not been proved safe to project"
    return None, f"{label}: not implemented yet -- {reason}"


# ---------------------------------------------------------------------------
# Picture -- an image on an exact planar surface
# ---------------------------------------------------------------------------

def _picture():
    """The pure `picture` module however `bridge` was loaded (see `_edgepick`)."""
    return _sibling("picture")


def _sibling(modname):
    try:
        return importlib.import_module(f"{__package__}.{modname}") if __package__ \
            else importlib.import_module(modname)
    except ImportError:
        pass
    import os
    import sys

    name = f"narwhal3d.{modname}"
    if name in sys.modules:
        return sys.modules[name]
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), f"{modname}.py")
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def picture_frame(geom):
    """The image frame stored on a Picture object (dict), or None for anything else."""
    try:
        text = geom.GetUserString("Narwhal3D:Picture")
    except Exception:  # noqa: BLE001
        return None
    return _picture().frame_from_json(text) if text else None


def _picture_frame_components(frame):
    """Validated ``(origin, u, v)`` tuples for an affine Picture frame."""
    try:
        values = tuple(tuple(float(c) for c in frame[key])
                       for key in ("origin", "u", "v"))
    except (KeyError, TypeError, ValueError) as exc:
        raise ValueError("Picture: origin, u and v must be numeric 3-D vectors") from exc
    if any(len(value) != 3 or not all(math.isfinite(c) for c in value)
           for value in values):
        raise ValueError("Picture: origin, u and v must be finite 3-D vectors")
    origin, u, v = values
    length_u = math.sqrt(sum(c * c for c in u))
    length_v = math.sqrt(sum(c * c for c in v))
    if length_u <= 1e-12 or length_v <= 1e-12:
        raise ValueError("Picture: the rectangle has no size")
    cross = (u[1] * v[2] - u[2] * v[1],
             u[2] * v[0] - u[0] * v[2],
             u[0] * v[1] - u[1] * v[0])
    area = math.sqrt(sum(c * c for c in cross))
    if area <= 1e-12 * length_u * length_v:
        raise ValueError("Picture: the frame vectors are collinear")
    return origin, u, v


def make_picture(frame):
    """The Picture's EXACT planar surface: a one-face brep spanning the affine frame
    (origin, origin + u, origin + u + v, origin + v), with the frame stored on it.

    (`the command behavior`): "draws a rectangular planar surface". A 2x2 degree-1
    `r3.NurbsSurface` also preserves a frame that an affine operation has sheared; there is
    nothing to facet. Raises ValueError for a degenerate frame.
    """
    origin, u, v = _picture_frame_components(frame)
    corners = (
        origin,
        tuple(origin[i] + u[i] for i in range(3)),
        tuple(origin[i] + u[i] + v[i] for i in range(3)),
        tuple(origin[i] + v[i] for i in range(3)),
    )
    surface = r3.NurbsSurface.Create(3, False, 2, 2, 2, 2)
    if surface is None:
        raise ValueError("Picture: could not allocate the planar surface")
    surface.KnotsU[0], surface.KnotsU[1] = 0.0, 1.0
    surface.KnotsV[0], surface.KnotsV[1] = 0.0, 1.0
    for indices, point in (((0, 0), corners[0]), ((1, 0), corners[1]),
                           ((1, 1), corners[2]), ((0, 1), corners[3])):
        surface.Points[indices] = r3.Point4d(*point, 1.0)
    if not surface.IsValid:
        raise ValueError("Picture: could not build a valid planar surface")
    brep = r3.Brep.CreateFromSurface(surface)
    if brep is None or not brep.IsValid:
        raise ValueError("Picture: could not build the planar surface")
    stored_frame = dict(frame)
    stored_frame["origin"], stored_frame["u"], stored_frame["v"] = \
        [list(value) for value in (origin, u, v)]
    brep.SetUserString(_picture().KEY, _picture().frame_to_json(stored_frame))
    return brep


# ---------------------------------------------------------------------------
# Trim / Split a PLANAR surface by curves -- exactly
# ---------------------------------------------------------------------------

def _planar_face_brep(geom):
    """The single PLANAR face of `geom` (a one-face brep), or None."""
    faces = getattr(geom, "Faces", None)
    if not isinstance(geom, r3.Brep) or faces is None or len(faces) != 1:
        return None
    try:
        return faces[0] if faces[0].IsPlanar() else None
    except Exception:  # noqa: BLE001
        return None


def planar_face_shape(geom):
    """The exact OCCT face of a planar surface object, or None when it is not one.

    A master-backed piece (a trimmed face with a hole, ) answers with its MASTER --
    its display proxy is triangles and must never be read. A plain one-face planar brep (a
    Picture, a trimmed plane, a box face from Explode) is rebuilt from its own boundary:
    every trim's 3-D edge serialized by `curve_recipe`, so a circular edge stays a
    `Geom_Circle`.
    """
    k = _kernel()
    occt = _occt()
    if occt is None:
        return None
    master = k.master_of(geom)
    if master is not None:
        faces = occt.unique_faces(master)
        if len(faces) == 1 and occt.face_plane(faces[0]) is not None:
            return faces[0]
        return None
    face = _planar_face_brep(geom)
    if face is None:
        return None
    loops = []
    ordered = [face.OuterLoop] + [lp for lp in face.Loops
                                  if lp.LoopType != r3.BrepLoopType.Outer]
    for lp in ordered:
        curves = []
        for ti in range(len(lp.Trims)):
            ei = lp.Trims[ti].EdgeIndex
            if ei < 0:
                continue
            d = curve_recipe(geom.Edges[ei].ToNurbsCurve())
            if d is None:
                return None
            curves.append(d)
        loops.append(curves)
    try:
        return occt.face_from_curve_loops(loops)
    except Exception:  # noqa: BLE001
        return None


def _project_to_plane(curve, origin, normal):
    """`curve` projected along `normal` onto the plane through `origin` -- exact for a
    NURBS (a parallel projection is affine, so it maps the control points)."""
    n = normal
    t = r3.Transform(1.0)
    for r in range(3):
        for c in range(3):
            setattr(t, f"M{r}{c}", (1.0 if r == c else 0.0) - n[r] * n[c])
        k = sum(n[c] * origin[c] for c in range(3))
        setattr(t, f"M{r}3", n[r] * k)
    dup = curve.Duplicate()
    dup.Transform(t)
    return dup


def _piece_geometry(face, source, shrink=False):
    """The document geometry for one OCCT planar piece, carrying `source`'s Picture frame.

    ONE outer loop: `r3.Brep.CreateTrimmedPlane` builds the exact trimmed face natively
    (valid, one face, its curved edges intact, survives a.3dm round-trip).
    WITH HOLES: rhino3dm cannot build one, so the piece is a MASTER (the exact OCCT face) +
    display PROXY, like a boolean -- and, like a boolean, it reaches the.3dm as triangles
    until writes real breps. Either way a `planar_face` recipe records the exact
    boundary, so it rebuilds after a reload and measures exactly.
    """
    occt = _occt()
    k = _kernel()
    loops = occt.face_loops(face)
    recipe = {"kind": "planar_face", "loops": loops}
    if shrink:
        recipe["shrink"] = True
        face = occt.from_recipe(recipe)
    geom = None
    if len(loops) == 1:
        o, x, y, _n = occt.face_plane(face)
        pc = r3.PolyCurve()
        for d in loops[0]:
            pc.Append(curve_from_recipe(d))
        trimmed = r3.Brep.CreateTrimmedPlane(
            r3.Plane(r3.Point3d(*o), r3.Vector3d(*x), r3.Vector3d(*y)), pc)
        if trimmed is not None and trimmed.IsValid and len(trimmed.Faces) == 1:
            geom = trimmed
            if shrink:
                k.register_master(geom, face)
    if geom is None:
        geom = _proxy_from_occt(face)
        k.register_master(geom, face)
    register_exact_output(geom, recipe)
    frame = picture_frame(source)
    if frame is not None:
        geom.SetUserString("Narwhal3D:Picture", _picture().frame_to_json(frame))
    return geom


def split_planar_surface(geom, cutters, shrink=False):
    """the reference CAD application's Split on a PLANAR surface: the pieces the `cutters` (curves) make.

    The cutters are projected into the surface's plane and the face is split EXACTLY by
    OCCT (`occt_backend.split_face`). Returns the list of piece geometries -- one piece (the
    surface unchanged) when nothing separates it. Raises ValueError, by name, for a surface
    that is not planar or when the kernel is unavailable; the alternative mesh splitter
    would facet curved geometry.
    """
    occt = _occt()
    if occt is None:
        raise ValueError("splitting a surface needs the OCCT kernel, which is not installed")
    face = planar_face_shape(geom)
    if face is None:
        raise ValueError("only PLANAR surfaces can be split or trimmed so far -- a curved "
                         "surface would need the mesh-derived trimmer, which facets it")
    o, _x, _y, n = occt.face_plane(face)
    wires = []
    for c in cutters:
        d = curve_recipe(_project_to_plane(c, o, n))
        if d is None:
            raise ValueError("a cutting curve could not be carried to the kernel")
        wires.append(occt.wire_from_curve(d))
    pieces = occt.split_face(face, wires)
    if len(pieces) < 2:
        return [geom]
    return [_piece_geometry(p, geom, shrink=shrink) for p in pieces]


def trim_planar_surface(geom, cutters, pick):
    """the reference CAD application's Trim on a PLANAR surface: split, then DROP the piece nearest `pick`
    ("Select the parts... to trim away", ). Returns the pieces kept, or the
    surface unchanged (one-element list) when the cutters do not separate it."""
    pieces = split_planar_surface(geom, cutters)
    if len(pieces) < 2:
        return pieces
    occt = _occt()
    k = _kernel()

    def dist(g):
        shape = k.master_of(g) or occt.from_recipe(k.recipe_of(g))
        return occt.distance_to_shape(shape, pick)

    drop = min(range(len(pieces)), key=lambda i: dist(pieces[i]))
    return [p for i, p in enumerate(pieces) if i != drop]


def surface_face_shape(geom, record=True):
    """``(face, recipe)`` -- the exact OCCT face of a SINGLE-FACE surface object
    (planar or curved) and the recipe it rebuilds from, or ``(None, reason)``.

    The master when there is one, else the recipe; a plain rhino3dm surface with neither
    (a Revolve, a NURBS patch) gets its own faces as its recipe (`record_exact_recipe`)."""
    occt = _occt()
    if occt is None:
        return None, "the OCCT kernel is not installed"
    if not isinstance(geom, r3.Brep):
        return None, "not a surface"
    k = _kernel()
    shape, recipe = _occt_operand(geom), k.recipe_of(geom)
    if shape is None or not recipe:
        if record:
            if record_exact_recipe(geom):
                shape, recipe = k.master_of(geom), k.recipe_of(geom)
        elif shape is None:
            # a PICK test must not change the document: build the shape, record nothing
            try:
                shape = occt.shape_from_brep_data(brep_data(geom))
            except Exception:  # noqa: BLE001
                shape = None
            recipe = recipe or "transient"
    if shape is None or not recipe:
        return None, "it has no exact shape"
    faces = occt.unique_faces(shape)
    if len(faces) != 1:
        return None, (f"it is a polysurface ({len(faces)} faces) -- splitting a "
                      f"polysurface is not implemented yet")
    return faces[0], recipe


def split_surface(geom, cutters, direction=None, shrink=False):
    """the reference CAD application's Split on ANY single-face surface: the pieces the `cutters` (curves) make,
    each EXACT (; a planar surface keeps 's route).

    How each curve meets the surface follows the command behavior (`occt_backend.curve_tools_on_face`):
    on the surface -> as is; planar -> projected along its plane normal; a line (no unique
    plane) -> along `direction` (the command passes the active CPlane Z -- the plan-view
    case); 3-D -> pulled by closest points. Returns ``(pieces, report)``; one piece (the
    surface itself) when nothing separates it. When `shrink` is True, shrinks each
    resulting piece's underlying surface to its active trim bounds. Raises ValueError by name."""
    if is_planar_surface(geom):
        return split_planar_surface(geom, cutters, shrink=shrink), ["planar surface"]
    occt = _occt()
    face, recipe = surface_face_shape(geom)
    if face is None:
        raise ValueError(f"that surface cannot be split: {recipe}")
    curves = []
    for c in cutters:
        d = curve_recipe(c)
        if d is None:
            raise ValueError("a cutting curve could not be carried to the kernel")
        # a LINE has no unique plane (`profile_normal` still returns one for it),
        # so it goes along `direction` -- the reference CAD application's plan-view rule
        if c.IsLinear():
            n = tuple(float(v) for v in direction) if direction is not None else None
        else:
            n = _true_plane_normal(c)
        curves.append([d, list(n) if n is not None else None])
    tools, report = occt.curve_tools_on_face(face, [(d, n) for d, n in curves])
    if not tools:
        return [geom], report
    # NATIVE: split + periodic-seam merge run in one `split_piece` replay ("*" = all pieces),
    # the same C++ that rebuilds each piece from its recipe.
    pieces = occt.unique_faces(occt.from_recipe({"kind": "split_piece", "a": recipe,
                                                 "curves": curves, "signature": "*"}))
    if len(pieces) < 2:
        return [geom], report
    frame = picture_frame(geom)
    out = []
    for p in pieces:
        piece_recipe = {"kind": "split_piece", "a": recipe, "curves": curves,
                        "signature": occt.face_signature(p)}
        if shrink:
            piece_recipe["shrink"] = True
            p = occt.from_recipe(piece_recipe)
        piece_geom = occt_backed(p, piece_recipe)
        if frame is not None:
            piece_geom.SetUserString("Narwhal3D:Picture", _picture().frame_to_json(frame))
        out.append(piece_geom)
    return out, report


def split_surface_isocurve(geom, points, direction="U", shrink=False, tolerance=1e-7):
    """Split a single-face surface along exact U/V/Both isocurves through `points`.

    Uses `native_split_isocurve` (Rust `pure_core`) to validate the surface UV domain,
    enforce strict interior split parameters, and sort/deduplicate cuts, then delegates
    the exact OCCT isocurve split and optional surface shrink to native `geometry_core`
    via `occt_backend.from_recipe` so live creation and save/reload replay share one
    implementation.
    """
    from . import native_split_isocurve

    occt = _occt()
    if occt is None:
        raise ValueError("splitting a surface by isocurves needs the OCCT kernel, "
                         "which is not installed")
    if not is_single_surface(geom):
        raise ValueError("Isocurve splitting supports single surfaces only")
    face, recipe = surface_face_shape(geom)
    if face is None:
        raise ValueError(f"that surface cannot be split: {recipe}")
    u0, u1, v0, v1, u_period, v_period = occt.face_uv_info(face)
    proj_tol = max(float(tolerance), 1e-7)
    uv_points = [occt.point_uv_on_face(face, pt, tol=proj_tol) for pt in points]
    plan = native_split_isocurve.plan_isocurve_split(
        (u0, u1),
        (v0, v1),
        direction,
        uv_points,
        u_period=u_period,
        v_period=v_period,
        param_tol=0.0,
    )
    compound = occt.from_recipe({
        "kind": "split_isocurve_piece",
        "a": recipe,
        "u_params": list(plan.u_params),
        "v_params": list(plan.v_params),
        "shrink": bool(shrink),
        "signature": "*",
    })
    pieces = occt.unique_faces(compound)
    if len(pieces) < 2:
        return [geom]
    if occt.face_plane(face) is not None and not shrink:
        return [_piece_geometry(p, geom, shrink=False) for p in pieces]
    frame = picture_frame(geom)
    out = []
    for p in pieces:
        if occt.face_plane(p) is not None and len(occt.face_loops(p)) == 1 and not shrink:
            out.append(_piece_geometry(p, geom, shrink=False))
            continue
        piece_recipe = {
            "kind": "split_isocurve_piece",
            "a": recipe,
            "u_params": list(plan.u_params),
            "v_params": list(plan.v_params),
            "signature": occt.face_signature(p),
        }
        if shrink:
            piece_recipe["shrink"] = True
        piece_geom = occt_backed(p, piece_recipe)
        if frame is not None:
            piece_geom.SetUserString("Narwhal3D:Picture", _picture().frame_to_json(frame))
        out.append(piece_geom)
    return out


def _true_plane_normal(c, rel_tol=1e-9):
    """The curve's plane normal ONLY if it really is planar. `profile_normal` returns a Newell normal for ANY closed curve -- a 3-D loop winding
    around a cylinder got Z and was \"projected\" along Z, missing the wall entirely."""
    n = profile_normal(c)
    if n is None:
        return None
    d = c.Domain
    pts = [c.PointAt(d.T0 + (d.T1 - d.T0) * i / 64) for i in range(65)]
    o = pts[0]
    size = max(max(abs(p.X - o.X), abs(p.Y - o.Y), abs(p.Z - o.Z)) for p in pts) or 1.0
    dev = max(abs((p.X - o.X) * n[0] + (p.Y - o.Y) * n[1] + (p.Z - o.Z) * n[2]) for p in pts)
    return n if dev <= rel_tol * max(1.0, size) else None


def trim_surface(geom, cutters, pick, direction=None):
    """the reference CAD application's Trim on any single-face surface: split, then DROP the piece nearest `pick`."""
    pieces, report = split_surface(geom, cutters, direction)
    if len(pieces) < 2:
        return pieces, report
    occt = _occt()
    k = _kernel()

    def dist(g):
        shape = k.master_of(g) or occt.from_recipe(k.recipe_of(g))
        return occt.distance_to_shape(shape, pick)

    drop = min(range(len(pieces)), key=lambda i: dist(pieces[i]))
    return [p for i, p in enumerate(pieces) if i != drop], report


def surface_distance(geom, point):
    """Distance from `point` to a single-face surface object's exact face (inf if none)."""
    if is_planar_surface(geom):
        return planar_surface_distance(geom, point)
    face, _r = surface_face_shape(geom, record=False) if isinstance(geom, r3.Brep) \
        else (None, None)
    return _occt().distance_to_shape(face, point) if face is not None else float("inf")


def planar_surface_distance(geom, point):
    """Distance from `point` to a planar surface object's exact face (inf if not one)."""
    occt = _occt()
    face = planar_face_shape(geom) if occt is not None else None
    return occt.distance_to_shape(face, point) if face is not None else float("inf")


def is_single_surface(geom):
    """True for a one-face surface object, planar or curved (not a polysurface, not a
    solid). Read from the document object's own faces -- no kernel call, no side effect."""
    if not isinstance(geom, r3.Brep) or geom.IsSolid:
        return False
    master = _kernel().master_of(geom)
    if master is not None:
        occt = _occt()
        return occt is not None and len(occt.unique_faces(master)) == 1
    return len(geom.Faces) == 1


def is_planar_surface(geom):
    """True for a one-face planar surface object (plain or master-backed)."""
    if _planar_face_brep(geom) is not None and _kernel().master_of(geom) is None:
        return True
    occt = _occt()
    master = _kernel().master_of(geom)
    if master is None or occt is None:
        return False
    faces = occt.unique_faces(master)
    return len(faces) == 1 and occt.face_plane(faces[0]) is not None


def _apply_picture_uvs(bm, frame):
    """Give a Picture's display mesh UVs solved against its frame (0..1 across the
    ORIGINAL rectangle, so a trimmed piece keeps its part of the image)."""
    # the runtime solves the frame per loop (host_core `frame_uv`)
    bm.uv_frame = [float(c) for key in ("origin", "u", "v") for c in frame[key]]
    if bm.face_count() and not all(math.isfinite(c) for c in bm.uv_frame):
        # the retired per-loop Python solve refused exactly this, naming the reason
        raise ValueError("Picture: non-finite or invalid frame/sizing input")
    bm.step(OP_FRAME_UV)


def _edgepick():
    """The edge picker, however `bridge` itself was loaded.

    Package and top-level imports do not cover direct-file loading when no parent package is
    available and the module directory is absent from `sys.path`. The third fallback loads
    the sibling module from this file's directory, independent of how `bridge` was loaded.
    """
    try:
        from . import edgepick
        return edgepick
    except ImportError:
        pass
    try:
        import edgepick
        return edgepick
    except ImportError:
        pass
    import importlib.util
    import os
    import sys

    name = "narwhal3d.edgepick"
    if name in sys.modules:
        return sys.modules[name]
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "edgepick.py")
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def pipe_occt(rail, radius, cap=False, end_radius=None, blend="Global", *,
              cap_mode=None, inner_radius=None, inner_end_radius=None,
              stations=None):
    """An ANALYTIC pipe along `rail`, or None if OCCT cannot carry the rail.

    Returns the display proxy with its master registered, like the booleans. a
    circular profile along a quarter-circle rail is **exactly one TORUS face**, and capped the
    volume matches an exact quarter-torus to 1.4e-14 % -- against a skinned loft that missed
    the ideal by 3.8e-05 and could never be exact, because its stations are samples.

    `end_radius` (different from `radius`) is the linear taper, ShapeBlending=Global: an
    exact CONE face on a line rail, a smooth B-spline law sweep otherwise. `stations` is an
    optional sequence of ``(normalized_arc_length, radius)`` interior stations along the rail,
    blended per span via OCCT ``Law_Composite`` (`OURS`). `cap_mode="Round"`
    closes open ends with exact OCCT hemispherical ``SPHERE`` faces, and `inner_radius` builds
    a two-wall hollow solid — all built and replayed natively via ``geometry_core``. All
    variants record durable recipes.
    """
    occt = _occt()
    if occt is None:
        return None
    profile = curve_recipe(rail)
    if profile is None:
        _decline("the rail could not be serialized for the kernel")
        return None
    effective_cap = str(cap_mode) if cap_mode is not None else ("Flat" if cap else "None")
    station_list = list(stations) if stations else []
    if station_list:
        if inner_radius is not None:
            _decline("Thick=Yes with intermediate radius stations is not implemented yet")
            return None
        # Sorted here so the recorded recipe is canonical; the native replay
        # (`geometry_core` `pipe_stations`) refuses an out-of-range, rail-end or duplicate
        # station by name, and that refusal is reported as the decline below.
        station_list = sorted((float(p), float(r)) for p, r in station_list)
    recipe = {"kind": "pipe", "rail": profile, "radius": float(radius)}
    if end_radius is not None and abs(float(end_radius) - float(radius)) > 1e-12:
        recipe["end_radius"] = float(end_radius)
        if blend != "Global":
            recipe["blend"] = str(blend)
    if station_list:
        recipe["stations"] = [[float(p), float(r)] for p, r in station_list]
        if blend != "Global":
            recipe["blend"] = str(blend)
    if inner_radius is not None:
        recipe["inner_radius"] = float(inner_radius)
        if (inner_end_radius is not None
                and abs(float(inner_end_radius) - float(inner_radius)) > 1e-12):
            recipe["inner_end_radius"] = float(inner_end_radius)
            if blend != "Global":
                recipe["blend"] = str(blend)
        recipe["cap"] = effective_cap
    elif effective_cap == "Round":
        recipe["cap"] = "Round"
    elif effective_cap == "Flat":
        recipe = {"kind": "cap", "a": recipe}
    elif effective_cap != "None":
        _decline(f"unsupported pipe cap mode {effective_cap!r}")
        return None
    try:
        shape = occt.from_recipe(recipe)
        proxy = _proxy_from_occt(shape)
    except Exception as e:  # noqa: BLE001
        _decline(f"{type(e).__name__}: {e}")
        return None
    _decline(None)
    k = _kernel()
    k.register_master(proxy, shape)
    k.record_recipe(proxy, recipe)
    return proxy


def document_object_from_shape(shape):
    """the document object for an IMPORTED OCCT shape (a STEP solid, shell or face):
    its exact polysurface  or the triangulated stand-in, with the shape registered as
    its master. It has no recipe -- like a polysurface from real the reference CAD application -- and after a save
    and reopen it is ADOPTED again from its own exact faces."""
    proxy = _proxy_from_occt(shape)
    _kernel().register_master(proxy, shape)
    return proxy


def mesh_from_triangles(vertices, faces):
    """An `r3.Mesh` from vertices and 3- or 4-sided faces (0-based).

    The result is explicitly mesh geometry rather than an analytic surface.
    """
    mesh = r3.Mesh()
    for v in vertices:
        mesh.Vertices.Add(float(v[0]), float(v[1]), float(v[2]))
    for f in faces:
        if len(f) == 3:
            mesh.Faces.AddFace(int(f[0]), int(f[1]), int(f[2]))
        elif len(f) == 4:
            mesh.Faces.AddFace(int(f[0]), int(f[1]), int(f[2]), int(f[3]))
        else:                                   # an n-gon: a fan, exactly its area
            for i in range(1, len(f) - 1):
                mesh.Faces.AddFace(int(f[0]), int(f[i]), int(f[i + 1]))
    return mesh


def mesh_to_bmesh(mesh):
    """A document MESH drawn as itself (no smoothing across its facets -- it IS facets)."""
    bm = _new_bmesh()
    bv = [bm.verts.new((v.X, v.Y, v.Z)) for v in mesh.Vertices]
    for i in range(len(mesh.Faces)):
        f = mesh.Faces[i]
        idx = [f[0], f[1], f[2]] + ([f[3]] if f[3] != f[2] else [])
        try:
            bm.faces.new([bv[j] for j in idx])
        except ValueError:
            pass                                # a duplicate face: bmesh refuses it
    return bm


def make_planar_srf(curves):
    """PlanarSrf -- the planar surfaces bounded by closed coplanar `curves`, holes
    from curves wholly inside others (the command behavior). Each piece is
    EXACT: one outer loop is a native trimmed plane, a holed piece a master + exact
    polysurface ('s `_piece_geometry`), both with a `planar_face` recipe.
    Raises ValueError by name: an open or non-planar curve, curves not in one plane."""
    occt = _occt()
    if occt is None:
        raise ValueError("PlanarSrf needs the OCCT kernel, which is not installed")
    if not curves:
        raise ValueError("select planar curves to build the surface")
    plane = None                       # (origin, unit normal) of the first curve
    loops = []
    for c in curves:
        if not c.IsClosed:
            raise ValueError("PlanarSrf needs CLOSED curves (an open curve bounds nothing)")
        n = profile_normal(c)
        if n is None:
            raise ValueError("PlanarSrf needs PLANAR curves")
        if plane is None:
            o = c.PointAtStart
            plane = ((o.X, o.Y, o.Z), n)
        (ox, oy, oz), (nx, ny, nz) = plane
        dom = c.Domain
        for i in range(33):
            q = c.PointAt(dom.T0 + (dom.T1 - dom.T0) * i / 32)
            if abs((q.X - ox) * nx + (q.Y - oy) * ny + (q.Z - oz) * nz) > 1e-7:
                raise ValueError("the curves are not all in the same plane")
        d = curve_recipe(c)
        if d is None:
            raise ValueError("a curve could not be carried to the kernel")
        loops.append([d])
    pieces = []
    try:
        for face_loops in occt.planar_regions(loops):
            face = occt.face_from_curve_loops(face_loops)
            pieces.append(_piece_geometry(face, None))
    except occt.KernelError as e:
        raise ValueError(str(e)) from e
    return pieces


def make_extrude_srf(geom, distance, direction=None, both=False, solid=True,
                     split_profile_kinks=False, split_at_tangents=False):
    """ExtrudeSrf -- a surface (or one face) extruded straight into a SOLID.

    (the command behavior): "A planar surface extrudes vertically to the
    surface plane by default"; `direction` (a unit vector) overrides that, and is REQUIRED
    for a non-planar surface (the command passes the CPlane Z, as the help says). `both`
    = BothSides; `solid=False` gives the open side surfaces only. Exact (OCCT
    `MakePrism`), with a `prism` recipe nesting the operand's, so it booleans and reloads.
    """
    occt = _occt()
    if occt is None:
        raise ValueError("ExtrudeSrf needs the OCCT kernel, which is not installed")
    shape, base = _exact_surface_operand(geom, occt)
    if shape is None or not base:
        raise ValueError("that surface has no exact shape to extrude")
    if direction is None:
        faces = occt.unique_faces(shape)
        pl = occt.face_plane(faces[0]) if len(faces) == 1 else None
        if pl is None:
            raise ValueError("a non-planar surface needs an extrusion direction")
        direction = pl[3]
    d = float(distance)
    if abs(d) <= 0.0:
        raise ValueError("the extrusion distance must not be zero")
    vec = [direction[0] * d, direction[1] * d, direction[2] * d]
    merged_tangents = False
    if not split_at_tangents and base.get("kind") == "planar_face":
        base, merged_tangents = _planar_face_split_at_tangents_recipe(
            base, split_at_tangents=False)
    rebuild_base = (split_profile_kinks or merged_tangents
                    or (base.get("kind") == "planar_face"
                        and (split_at_tangents or _has_nurbs_profile(base.get("loops")))))
    if rebuild_base:
        if base.get("kind") != "planar_face":
            raise ValueError("profile kink splitting requires an exact planar region recipe")
        kink_ver = 2 if split_at_tangents else 1
        base = _version_extrusion_profiles(base, version=kink_ver)
    recipe = {"kind": "prism", "a": base, "dir": vec, "both": bool(both),
              "solid": bool(solid)}
    if split_at_tangents:
        recipe["split_at_tangents"] = True
    try:
        live_recipe = recipe
        if not split_at_tangents:
            if rebuild_base:
                shape = occt.from_recipe(base)
            live_recipe = dict(recipe, a=occt.native_master_recipe(shape))
        out = occt.from_recipe(live_recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(f"ExtrudeSrf: {e}") from e
    if solid and not occt.is_airtight(out):
        raise ValueError("ExtrudeSrf: the result is not a closed solid")
    return occt_backed(out, recipe)


def make_extrude_srf_to_boundary(geom, boundary_geom, direction=None, both=False, solid=True,
                                 split_at_tangents=False):
    """ExtrudeSrf ToBoundary -- exact OCCT prism split by `boundary_geom`.

    Records a durable `extrude_to_boundary` recipe so the result booleans and reloads.
    """
    occt = _occt()
    if occt is None:
        raise ValueError("ExtrudeSrf needs the OCCT kernel, which is not installed")
    if both:
        raise ValueError("ToBoundary cannot be combined with BothSides")
    shape, base = _exact_surface_operand(geom, occt)
    if shape is None or not base:
        raise ValueError("that surface has no exact shape to extrude")
    bnd_shape, bnd_recipe = _exact_surface_operand(boundary_geom, occt)
    if bnd_shape is None or not bnd_recipe:
        raise ValueError("the boundary object has no exact surface to extrude to")
    if direction is None:
        faces = occt.unique_faces(shape)
        pl = occt.face_plane(faces[0]) if len(faces) == 1 else None
        if pl is None:
            raise ValueError("a non-planar surface needs an extrusion direction")
        direction = pl[3]
    if base.get("kind") == "planar_face":
        if split_at_tangents:
            base = _version_extrusion_profiles(base, version=2)
        else:
            base, _ = _planar_face_split_at_tangents_recipe(base, split_at_tangents=False)
            if _has_nurbs_profile(base.get("loops")):
                base = _version_extrusion_profiles(base, version=1)
    recipe = {
        "kind": "extrude_to_boundary",
        "source_kind": "shape",
        "source": base,
        "boundary": bnd_recipe,
        "dir": [float(c) for c in direction],
        "both": False,
        "solid": bool(solid),
    }
    if split_at_tangents:
        recipe["split_at_tangents"] = True
    try:
        out = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(f"ExtrudeSrf: {e}") from e
    if solid and not occt.is_airtight(out):
        raise ValueError("ExtrudeSrf: the result is not a closed solid")
    return occt_backed(out, recipe)


def _check_polysurface_planar_faces(occt, native_gumball_extrude, faces, ax, d):
    """Validate every planar face of a polysurface via Rust before open/solid extrusion."""
    for face_idx, face in enumerate(faces, start=1):
        plane = occt.face_plane(face)
        if plane is not None:
            try:
                native_gumball_extrude.plan_face_extrude(
                    "extrude_axis", ax, plane[3], d
                )
            except native_gumball_extrude.InPlaneExtrudeAxisError as exc:
                raise ValueError(
                    f"whole-polysurface extrusion refused: face {face_idx}: "
                    "extrusion direction lies in the face plane"
                ) from exc


def _diagnose_polysurface_extrude_failure(occt, faces, base, vec, both, solid, err):
    """Name the first failing or degenerate face prism (planar or curved) on OCCT failure."""
    for face_idx, face in enumerate(faces, start=1):
        prism_recipe = {
            "kind": "prism",
            "a": {"kind": "face", "a": base, "index": face_idx},
            "dir": list(vec),
            "both": bool(both),
            "solid": bool(solid),
        }
        is_curved = occt.face_plane(face) is None
        try:
            face_out = occt.from_recipe(prism_recipe)
            if solid and (occt.solid_count(face_out) != 1 or not occt.is_airtight(face_out)):
                reason = (
                    "curved face prism is degenerate / tangent to extrusion direction"
                    if is_curved
                    else "extrusion direction produces a degenerate prism"
                )
                raise ValueError(
                    f"whole-polysurface extrusion refused: face {face_idx}: {reason}"
                ) from err
        except ValueError:
            raise
        except Exception:  # noqa: BLE001
            reason = (
                "curved face prism is degenerate / tangent to extrusion direction"
                if is_curved
                else "extrusion direction lies in the face plane or produces a degenerate prism"
            )
            raise ValueError(
                f"whole-polysurface extrusion refused: face {face_idx}: {reason}"
            ) from err
    raise ValueError(f"whole-polysurface extrusion failed ({err})") from err


def gumball_extrude(geom, axis_dir, distance, part=None, both=False, solid=True,
                    extend=False, mode=None):
    """What a Gumball EXTRUDE drag makes. Returns a NEW exact object
    (master + recipe) or raises ValueError, naming what is not built.

    (the command behavior, extrude): "A closed planar curve or a surface can be
    extruded as a solid. An inner edge loop of a surface can be extruded as a separate
    solid. Drag with Ctrl to force extruding a closed planar curve or a surface as an open
    object." "Both sides -- Shift... only available when a surface or a curve is
    selected." "Extend Face -- Shift... only available when all the surrounding faces are
    planar."

    * `axis_dir` is the Gumball axis (or in-plane Move-2D drag direction for
      `"extrude_plane"`) that was dragged, `distance` the signed drag along it, and
      `mode` one of `"extrude_axis"`, `"extrude_plane"`, `"extrude_scale"`, or
      `"extrude_open"` (default `"extrude_axis"`).
    * a CURVE: a closed planar curve with `solid` gives a capped solid, anything else a
      surface (`extrude_curve`, recipe `extrusion`);
    * a SURFACE (one face, no `part`): `make_extrude_srf` gives a solid, or the open sides
      when `solid` is False (Ctrl);
    * an OPEN POLYSURFACE (multiple faces, not airtight, no `part`): OURS -- sweeps each
      face as an exact `prism` and unions them into ONE airtight solid with a durable
      nested `boolean`/`prism`/`face` recipe (or open boundary `prism` when `solid=False`).
      A closed solid refuses by name and instructs the user to pick one of its faces;
    * `part=("face", id)` of a SOLID: PUSH/PULL. Vector and boolean op (`UNION` outward,
      `DIFFERENCE` inward) are planned in Rust (`native_gumball_extrude.plan_face_extrude`).
      `extrude_axis` and `extrude_plane` sweep along `axis_dir`; OURS: `extrude_scale`
      sweeps along the selected planar face's own outward normal. The result must be ONE
      airtight solid whose recipe nests the solid's recipe;
    * not implemented, and refused by name: `extend` (Extend Face), inner loops / edges /
      vertices, a curved face, `both` on a solid's face, an axis lying in the face's
      plane, and bare triangulated display proxies without exact masters/recipes.
    """
    from . import native_gumball_extrude

    occt = _occt()
    if occt is None:
        raise ValueError("a Gumball extrude needs the OCCT kernel, which is not installed")
    if extend:
        raise ValueError("Gumball Extend Face is not implemented yet")
    effective_mode = "extrude_axis" if mode is None else mode
    if effective_mode not in ("extrude_axis", "extrude_plane", "extrude_scale", "extrude_open"):
        raise ValueError(f"unsupported Gumball extrude mode: {effective_mode}")
    if effective_mode == "extrude_open":
        solid = False
    ax = [float(c) for c in axis_dir]
    n = math.sqrt(sum(c * c for c in ax))
    if n <= 0.0:
        raise ValueError("the extrude axis has no direction")
    ax = [c / n for c in ax]
    d = float(distance)
    if d == 0.0:
        raise ValueError("the extrusion distance must not be zero")
    if part is None:
        if isinstance(geom, r3.Curve):
            if effective_mode == "extrude_scale":
                # OURS: Ctrl-drag on a scale handle is scoped to planar faces / planar surfaces.
                raise ValueError("Gumball Ctrl-drag on a scale handle requires a selected "
                                 "planar face or single planar surface")
            closed_planar = bool(geom.IsClosed) and profile_normal(geom) is not None
            return extrude_curve(geom, d, direction=ax, both=both,
                                 solid=bool(solid) and closed_planar)
        if isinstance(geom, (r3.Brep, r3.Extrusion, r3.Surface)):
            source, shape = _subobject_source(geom)
            if source not in ("master", "recipe") or shape is None:
                raw_faces = getattr(geom, "Faces", None)
                if raw_faces is not None and len(raw_faces) != 1:
                    raise ValueError("that polysurface has no exact shape (no master or "
                                     "recipe) to extrude")
                if effective_mode == "extrude_scale":
                    return make_extrude_srf(geom, d, direction=None, both=both,
                                            solid=bool(solid))
                return make_extrude_srf(geom, d, direction=ax, both=both, solid=bool(solid))
            faces = occt.unique_faces(shape)
            is_closed = bool(occt.is_airtight(shape) or occt.solid_count(shape) > 0)
            vec, strategy = native_gumball_extrude.plan_polysurface_extrude(
                len(faces), is_closed, bool(solid), ax, d
            )
            if strategy == "single_face":
                if effective_mode == "extrude_scale":
                    # OURS: Ctrl-drag on a scale handle extrudes a planar surface along its normal.
                    return make_extrude_srf(geom, d, direction=None, both=both,
                                            solid=bool(solid))
                return make_extrude_srf(geom, d, direction=ax, both=both, solid=bool(solid))
            if effective_mode == "extrude_scale":
                # OURS: Ctrl-drag on a scale handle is scoped to planar faces / planar surfaces.
                raise ValueError("Gumball Ctrl-drag on a scale handle requires a selected "
                                 "planar face or single planar surface")
            base = _kernel().recipe_of(geom)
            if not base:
                raise ValueError("that polysurface has no exact recipe to extrude")
            _check_polysurface_planar_faces(occt, native_gumball_extrude, faces, ax, d)
            if strategy == "open_polysurface_open":
                recipe = {"kind": "prism", "a": base, "dir": list(vec),
                          "both": bool(both), "solid": False}
                try:
                    out = occt.from_recipe(recipe)
                except Exception as e:  # noqa: BLE001
                    _diagnose_polysurface_extrude_failure(
                        occt, faces, base, vec, both, False, e
                    )
                return occt_backed(out, recipe)
            # OURS: Whole-polysurface solid extrusion sweeps each face of the open
            # polysurface along the drag vector and unions them into ONE airtight solid
            # using a balanced pairwise UNION tree (O(log N) depth, staying well under
            # MAX_RECIPE_DEPTH) of durable face/prism/boolean recipes.
            # This 6-line dict-nesting loop stays in Python host glue because it only
            # structures JSON recipe dicts for OCCT replay (no geometry or numeric math).
            layer = [
                {
                    "kind": "prism",
                    "a": {"kind": "face", "a": base, "index": face_idx},
                    "dir": list(vec),
                    "both": bool(both),
                    "solid": True,
                }
                for face_idx in range(1, len(faces) + 1)
            ]
            while len(layer) > 1:
                next_layer = []
                for idx in range(0, len(layer), 2):
                    if idx + 1 < len(layer):
                        next_layer.append(
                            {"kind": "boolean", "op": "UNION", "a": layer[idx], "b": layer[idx + 1]}
                        )
                    else:
                        next_layer.append(layer[idx])
                layer = next_layer
            recipe = layer[0]
            try:
                out = occt.from_recipe(recipe)
            except Exception as e:  # noqa: BLE001
                _diagnose_polysurface_extrude_failure(
                    occt, faces, base, vec, both, True, e
                )
            if occt.solid_count(out) != 1 or not occt.is_airtight(out):
                raise ValueError("whole-polysurface extrusion did not produce ONE closed "
                                 "solid -- nothing changed")
            return occt_backed(out, recipe)
        raise ValueError(f"a {type(geom).__name__} cannot be extruded")

    kind, sub_id = part
    if kind != "face":
        raise ValueError(f"extruding a {kind} with the Gumball is not implemented yet "
                         f"(inner edge loops included) -- a face is")
    if both:
        raise ValueError("extruding a solid's face to both sides is not implemented "
                         "(the help allows Shift only for a curve or a surface)")
    if not solid:
        raise ValueError(
            "Gumball: Ctrl-drag Open Extrude on a solid's face is not implemented yet "
            "(open push/pull is not defined by the help)"
        )
    source, shape = _subobject_source(geom)
    base = _kernel().recipe_of(geom) if source in ("master", "recipe") else None
    if source not in ("master", "recipe") or not base:
        raise ValueError("that object has no exact solid (no recipe), so its face cannot "
                         "be pushed or pulled exactly")
    if not occt.is_airtight(shape):
        raise ValueError("push/pull works on a closed solid")
    faces = occt.unique_faces(shape)
    i = int(sub_id)
    if i < 1 or i > len(faces):
        raise SubObjectError(f"face {i} is out of range; this solid has {len(faces)} faces "
                             f"numbered 1..{len(faces)}")
    plane = occt.face_plane(faces[i - 1])
    if plane is None:
        raise ValueError("pushing or pulling a CURVED face is not implemented yet")
    vec, op = native_gumball_extrude.plan_face_extrude(effective_mode, ax, plane[3], d)
    # The tool is the face REBUILT from its own exact loops (`planar_face`), not the solid's
    # face itself. on a drilled box's top face: a prism of the solid's own face
    # shares its edges with the solid, and the union then kept the hole as TWO coaxial
    # CYLINDER faces that UnifySameDomain would not merge. The same prism built from the
    # rebuilt face unions to ONE cylinder. It is also self-contained, so the recipe does
    # not depend on face numbering.
    tool = {"kind": "prism",
            "a": {"kind": "planar_face", "loops": occt.face_loops(faces[i - 1])},
            "dir": list(vec), "both": False, "solid": True}
    recipe = {"kind": "boolean", "op": op, "a": base, "b": tool}
    try:
        out = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        if "no solid" in str(e):
            raise ValueError("that push leaves nothing -- it goes right through the solid, "
                             "so it does not leave ONE closed solid; nothing changed") from e
        raise ValueError(f"the push/pull failed ({e})") from e
    if occt.solid_count(out) != 1 or not occt.is_airtight(out):
        raise ValueError("that push/pull does not leave ONE closed solid (pushed right "
                         "through?) -- nothing changed")
    return occt_backed(out, recipe)


def make_edge_srf(curves):
    """EdgeSrf -- the surface whose edges ARE the 2, 3 or 4 `curves` (the command behavior: "The edges of the created surface can precisely match the input
    curves"). The curves may be picked in any order and direction: they are chained into a
    loop by their end points (within 1e-7). Two curves are closed with the straight
    segments between their ends -- a RULED surface. Exact Coons patch (OCCT
    `GeomFill_BSplineCurves`, see `occt_backend.make_edge_surface`), recipe `edge_surface`.
    """
    occt = _occt()
    if occt is None:
        raise ValueError("EdgeSrf needs the OCCT kernel, which is not installed")
    if len(curves) not in (2, 3, 4):
        raise ValueError("EdgeSrf needs 2, 3 or 4 curves")
    nc = [c.ToNurbsCurve() if not isinstance(c, r3.NurbsCurve) else c.Duplicate()
          for c in curves]
    if any(c.IsClosed for c in nc):
        raise ValueError("EdgeSrf needs OPEN curves (\"Select 2, 3, or 4 open curves\")")
    if len(nc) == 2:
        # a RULED surface: orient b parallel to a, then loop a -> b's end -> back along b
        a, b = nc
        if a.PointAtStart.DistanceTo(b.PointAtEnd) < a.PointAtStart.DistanceTo(b.PointAtStart):
            b.Reverse()
        back = b.Duplicate()
        back.Reverse()
        nc = [a, r3.LineCurve(a.PointAtEnd, b.PointAtEnd).ToNurbsCurve(), back,
              r3.LineCurve(b.PointAtStart, a.PointAtStart).ToNurbsCurve()]
    ordered = [nc[0]]
    rest = nc[1:]
    tol = 1e-7
    while rest:
        end = ordered[-1].PointAtEnd
        hit = None
        for i, c in enumerate(rest):
            if c.PointAtStart.DistanceTo(end) <= tol:
                hit = (i, False)
                break
            if c.PointAtEnd.DistanceTo(end) <= tol:
                hit = (i, True)
                break
        if hit is None:
            raise ValueError("the curves do not meet end to end, so they bound no surface")
        c = rest.pop(hit[0])
        if hit[1]:
            c.Reverse()
        ordered.append(c)
    if ordered[-1].PointAtEnd.DistanceTo(ordered[0].PointAtStart) > tol:
        raise ValueError("the curves do not close into a loop, so they bound no surface")
    dicts = []
    for c in ordered:
        d = curve_recipe(c)
        if d is None:
            raise ValueError("a curve could not be carried to the kernel")
        dicts.append(d)
    recipe = {"kind": "edge_surface", "curves": dicts}
    try:
        shape = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(f"EdgeSrf: {e}") from e
    return occt_backed(shape, recipe)


#: a face pick is AMBIGUOUS when the second-nearest face is within this factor of
#: the nearest (as `edgepick.AMBIGUITY_RATIO` for edges) -- refused, never guessed.
FACE_PICK_AMBIGUITY = 1e-6


def faces_at_points(geom, points):
    """the 1-based `unique_faces` indices of `geom`'s exact solid nearest each picked
    point (a pick ON a face). Raises ValueError, by name, for a pick off the solid or one
    equally near two faces (an edge)."""
    occt = _occt()
    shape = _occt_operand(geom) if occt is not None else None
    if shape is None:
        raise ValueError("that object has no exact solid")
    out = []
    rows = occt.part_distances(shape, "face", points)
    for p, row in zip(points, rows):
        d = sorted((v, i) for i, v in enumerate(row, start=1))
        if d[0][0] > 1e-6 * max(1.0, max(abs(c) for c in p)):
            raise ValueError(f"the pick {tuple(round(c, 4) for c in p)} is not on the solid")
        if len(d) > 1 and d[1][0] - d[0][0] <= FACE_PICK_AMBIGUITY:
            raise ValueError(f"the pick {tuple(round(c, 4) for c in p)} is on an EDGE -- "
                             f"pick inside a face")
        out.append(d[0][1])
    return sorted(set(out))


def shell_occt(geom, remove_points, thickness, remove_faces=()):
    """Shell -- `geom`'s exact solid hollowed inward to `thickness`, the faces under
    `remove_points` and the 1-based `unique_faces` indices `remove_faces` (a viewport
    face pick) removed. Exact (OCCT MakeThickSolid), recipe `shell`. Raises ValueError
    by name."""
    occt = _occt()
    if occt is None:
        raise ValueError("Shell needs the OCCT kernel, which is not installed")
    k = _kernel()
    shape = _occt_operand(geom)
    base = k.recipe_of(geom)
    if (shape is None or not base) and isinstance(geom, r3.Brep) and record_exact_recipe(geom):
        shape, base = k.master_of(geom), k.recipe_of(geom)
    if shape is None or not base:
        raise ValueError("that object has no exact solid")
    if occt.solid_count(shape) != 1:
        raise ValueError("Shell works on a closed solid (\"Shell only operates on simple, "
                         "solid, manifold polysurfaces\")")
    count = len(occt.unique_faces(shape))
    bad = [f for f in remove_faces if type(f) is not int or not 1 <= f <= count]
    if bad:
        raise ValueError(f"face {bad[0]!r} is not a face of the solid")
    remove = sorted(set(faces_at_points(geom, remove_points) if remove_points else ())
                    | set(remove_faces))
    if len(remove) >= count:
        raise ValueError("leave at least one face unselected")
    recipe = {"kind": "shell", "a": base, "remove": remove, "thickness": float(thickness)}
    try:
        out = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(str(e)) from e
    if not occt.is_airtight(out):
        raise ValueError("the shelled result is not a closed solid -- try a thinner wall")
    return occt_backed(out, recipe)


def edit_shell_thickness_occt(geom, thickness):
    """Shell EditThickness -- rebuild a shelled solid from its durable ``shell``
    recipe with a new wall `thickness`, preserving its base recipe, removed face
    indices, and any post-shell transform (`xform`). Exact (OCCT MakeThickSolid),
    recipe `shell`. Raises ValueError by name on non-shelled / recipe-less objects
    or invalid thickness.

    OURS: Replays the durable `"shell"` recipe stored on `geom` rather than
    approximating or mutating viewport meshes, refusing non-shelled solids by name.
    """
    from . import native_offset_shell

    occt = _occt()
    if occt is None:
        raise ValueError("Shell EditThickness needs the OCCT kernel, which is not installed")
    k = _kernel()
    recipe = k.recipe_of(geom)
    remove, new_thickness = native_offset_shell.validate_shell_edit(recipe, thickness)
    updated = dict(recipe)
    updated["remove"] = list(remove)
    updated["thickness"] = new_thickness
    try:
        out = occt.from_recipe(updated)
    except Exception as e:  # noqa: BLE001
        raise ValueError(str(e)) from e
    if not occt.is_airtight(out):
        raise ValueError("the shelled result is not a closed solid -- try a thinner wall")
    return occt_backed(out, updated)


def offset_surface_solid(geom, distance):
    """OffsetSrf Solid=Yes -- the closed solid between a single surface and its
    offset. Exact (OCCT MakeThickSolidBySimple), recipe `thick_surface`."""
    occt = _occt()
    if occt is None:
        raise ValueError("OffsetSrf Solid=Yes needs the OCCT kernel, which is not installed")
    face, recipe = surface_face_shape(geom)
    if face is None:
        raise ValueError(f"that surface cannot be offset: {recipe}")
    rec = {"kind": "thick_surface", "a": recipe, "distance": float(distance)}
    try:
        out = occt.from_recipe(rec)
    except Exception as e:  # noqa: BLE001
        raise ValueError(str(e)) from e
    if not occt.is_airtight(out):
        raise ValueError("the offset solid is not closed")
    return occt_backed(out, rec)


def offset_polysurface_occt(geom, distance, *, solid=False, corner="Sharp", tolerance=0.0):
    """OffsetSrf on a joined polysurface or closed solid (exact OCCT offset, sharp corners).

    Records a durable ``offset`` recipe node so the result rebuilds exactly after save/reload.
    Refuses proxy-only breps (no exact master/recipe), unsupported corner modes, and invalid or
    self-intersecting offsets by name with ``ValueError``.
    """
    from . import native_offset_shell

    occt = _occt()
    if occt is None:
        raise ValueError("OffsetSrf on polysurfaces needs the OCCT kernel, which is not installed")
    k = _kernel()
    shape = _occt_operand(geom)
    base = k.recipe_of(geom)
    if (shape is None or not base) and isinstance(geom, r3.Brep) and record_exact_recipe(geom):
        shape, base = k.master_of(geom), k.recipe_of(geom)
    if shape is None or not base:
        raise ValueError("that polysurface is a proxy-only brep with no exact master or recipe")
    is_closed = bool(occt.is_airtight(shape))
    dist, _thickening, expect_closed = native_offset_shell.plan_offset_polysurface(
        distance,
        solid=bool(solid),
        corner=corner,
        is_closed_input=is_closed,
        tolerance=tolerance,
    )
    recipe = {"kind": "offset", "a": base, "distance": float(dist), "solid": bool(solid)}
    try:
        out = occt.from_recipe(recipe)
    except Exception as e:  # noqa: BLE001
        raise ValueError(str(e)) from e
    if expect_closed and not occt.is_airtight(out):
        raise ValueError("the offset solid is not airtight")
    return occt_backed(out, recipe)


def cap_planar_holes_occt(geom, tolerance=1e-6):
    """Exact planar lids at document absolute `tolerance`, or None with a reason.

    Callers should pass document tolerance explicitly; 1e-6 is the historical
    compatibility default. No mesh fallback is performed by this entry point.
    Source geometry/master/history are unchanged. Success has one exact airtight
    solid master and a verified nested source/snapshot/result recipe tree.
    """
    occt = _occt()
    if occt is None:
        _decline("OCCT unavailable for exact Cap")
        return None
    k = _kernel()
    # Never rebuild a recipe in the app while preparing Cap: its BinTools may
    # carry hostile counts. Only live process-local masters are serialized here.
    operand, base = k.master_of(geom), k.recipe_of(geom)
    if operand is None and not base:
        _decline("the shape has no registered master and no rebuildable recipe")
        return None
    try:
        from . import cap_worker
        data = occt.shape_to_bytes(operand, triangles=False) if operand is not None else None
        shape, rec = cap_worker.submit('create', source=data, recipe=base, tolerance=tolerance)
        proxy = _onbrep().exact_brep(shape, occt)
        if proxy is None or not proxy.IsValid or not proxy.IsSolid:
            raise k.KernelError("exact Cap document conversion failed: "
                                f"{_onbrep().last_error()}; no faceted fallback")
        if (not proxy.SetUserString(k.DOCUMENT_FORM_KEY, "exact")
                or not k.record_recipe(proxy, rec)):
            raise k.KernelError("exact Cap could not persist its recipe tree")
    except Exception as e:  # noqa: BLE001
        _decline(f"{type(e).__name__}: {e}")
        return None
    k.register_master(proxy, shape)
    _decline(None)
    return proxy


def bevel_affected_edges_occt(geom, size, edge_indices, chamfer=False):
    """Source edge ids OCCT will include through automatic tangent propagation."""
    occt = _occt()
    operand = _occt_operand(geom) if occt is not None else None
    if operand is None:
        return []
    return occt.bevel_affected_edges(operand, size, edge_indices, chamfer=chamfer)


def bevel_edge_endpoints_occt(geom, edge_indices):
    """Exact ordered world endpoints for independent radius handles; id -> [start, end].

    Raises ValueError rather than inventing handles when no exact operand is available.
    Pass these anchors back as `edge_endpoints` if topology orientation may have changed.
    """
    occt = _occt()
    operand = _occt_operand(geom) if occt is not None else None
    if operand is None:
        raise ValueError("fillet endpoints require an exact master or rebuildable recipe")
    return occt.bevel_edge_endpoints(operand, edge_indices)


def bevel_edge_sections_occt(geom, size, edge_indices, edge_radii=None, edge_endpoints=None):
    """Cacheable exact section handles, independent of solid Preview (including Preview=No).

    Return {edge_id: [start_record, end_record]}, ordered by the supplied endpoint anchors
    or `bevel_edge_endpoints_occt`. Records contain anchor, radius, curve (exact arc recipe),
    circle_center and grip_point (arc midpoint); all coordinates are world XYZ lists.
    `curve_from_recipe(record["curve"])` converts the arc to exact rhino3dm geometry.
    Radius/anchor arguments follow `bevel_edges_occt`; size supplies unlisted edge radii.

    Call once per input edit and cache for drawing. OCCT Simulate computes sections only:
    no candidate solid, meshing, proxy or master registration. The input master is reused;
    a recipe-only input may need its existing operand rebuilt. This does not certify that
    a later solid build succeeds. None + last_occt_decline() means discard the cached data.
    """
    occt = _occt()
    if occt is None:
        _decline("fillet section preview requires the OCCT kernel")
        return None
    try:
        operand = _occt_operand(geom)
        if operand is None:
            raise ValueError("fillet section preview requires an exact master or recipe")
        sections = occt.bevel_edge_sections(operand, size, edge_indices,
                                            edge_radii=edge_radii,
                                            edge_endpoints=edge_endpoints)
    except Exception as e:  # noqa: BLE001
        _decline(f"{type(e).__name__}: {e}")
        return None
    _decline(None)
    return sections


def bevel_face_edges_occt(geom, face_index):
    """Extract 1-based edge descriptors of face `face_index` on exact solid `geom`."""
    occt = _occt()
    operand = _occt_operand(geom) if occt is not None else None
    if operand is None:
        raise ValueError("face edges require an exact master or rebuildable recipe")
    return occt.face_edge_descriptors(operand, face_index)


def solid_from_recipe_occt(recipe):
    """Rebuild an exact OCCT-backed display proxy from a durable recipe."""
    occt = _occt()
    if occt is None:
        raise ValueError("this command needs the OCCT kernel, which is not installed")
    k = _kernel()
    shape = occt.from_recipe(recipe)
    proxy = _proxy_from_occt(shape)
    if not k.record_recipe(proxy, recipe):
        raise ValueError("could not persist the rebuilt recipe")
    k.register_master(proxy, shape)
    return proxy


def bevel_edges_occt(geom, size, chamfer=False, edge_points=None, edge_indices=None,
                     edge_radii=None, edge_endpoints=None, trim_and_join=True):
    """An ANALYTIC edge fillet/chamfer via OpenCASCADE, or None if not possible.

    Returns the display proxy with its analytic master registered, exactly like
    `boolean_occt`. Returns None -- rather than approximating -- when `geom` has no master
    and no rebuildable recipe. A declined variable law must NOT fall back to a scalar or mesh.

    `edge_radii`: {edge_id: (rStart, rEnd)}, or [(edge_id, (rStart, rEnd)), ...].
    Only those edges are selected when edge_indices/edge_points are omitted. Other explicitly
    selected edges retain `size`. `edge_endpoints` optionally maps those same ids to two XYZ
    anchors (from `bevel_edge_endpoints_occt`); otherwise the current edge direction is used.
    Unequal radii require isolated open OCCT contours, and a replayable operand recipe.
    Failure returns None and sets `last_occt_decline()`; no previous candidate is retained.

    against the mesh route it replaces, a 4x4x4 box with every edge beveled by 0.5:

        route          faces  surface types
        bmesh.ops.bevel  492  64 planar + 428 warped quads -- a facet soup
        OCCT fillet       26  {PLANE: 6, CYLINDER: 12, SPHERE: 8}, airtight, vol 61.5922
        OCCT chamfer      26  {PLANE: 26}, airtight, vol 58.6667

    A fillet's blend is a real CYLINDER along each edge and a real SPHERE at each corner,
    which is what the reference CAD application produces and what `bmesh.ops.bevel` fundamentally cannot. A chamfer
    is all PLANEs, which is correct rather than a shortcut: a flat cut has no curvature.
    """
    occt = _occt()
    if occt is None:
        return None
    if not math.isfinite(size) or size <= 0:
        _decline("a bevel size must be finite and positive")
        return None
    operand = _occt_operand(geom)
    if operand is None:
        _decline("the solid has no registered master and no rebuildable recipe")
        return None

    # resolve world points to EDGE INDICES with our own picker, not a kernel one.
    # The edges are read off `operand` (not `geom`'s master) so the indices refer to the very
    # shape being beveled -- reading them from a different shape would be a silent off-by-one
    # waiting to happen.
    if edge_points and edge_indices is not None:
        raise ValueError("name bevel edges by stable ids or points, not both")
    indices = ([int(index) for index in edge_indices]
               if edge_indices is not None else None)
    if edge_points:
        try:
            curves = occt.edge_curves(operand)
            indices = _edgepick().pick_all(curves, edge_points)
        except Exception as e:  # noqa: BLE001
            # An AMBIGUOUS pick is a real answer the user needs to see, so it propagates as a
            # ValueError rather than silently falling back to beveling every edge.
            raise ValueError(str(e)) from e

    k = _kernel()
    base = k.recipe_of(geom)
    try:
        radii = occt._bevel_radius_map(edge_radii)
        if radii is not None:
            if not base:
                raise ValueError("variable fillet requires a rebuildable operand recipe")
            if indices is None:
                indices = list(radii)
        if indices is not None:
            indices = list(dict.fromkeys(indices))

        def _build_bevel_recipe(base_recipe):
            rec = {"kind": "chamfer" if chamfer else "fillet",
                   "size": float(size), "a": base_recipe}
            if not trim_and_join:
                rec["trim_and_join"] = False
            if indices is not None:
                # IDs are hints; exact signatures survive topology reorder on replay.
                rec["edges"] = indices
                rec["edge_targets"] = [
                    occt.local_subobject_signature(operand, "edge", index)
                    for index in indices]
                if radii is not None:
                    anchors = occt.bevel_edge_endpoints(operand, indices)
                    if edge_endpoints is not None:
                        anchors.update(dict(edge_endpoints))
                    # Aligned with edge_targets, in the OPERAND's world frame. The existing
                    # outer xform moves the finished fillet, not these construction anchors.
                    rec["edge_radii"] = [list(radii.get(i, (size, size))) for i in indices]
                    rec["edge_endpoints"] = [anchors[i] for i in indices]
            return rec

        if not trim_and_join:
            # Single native implementation (recipe_bevels.inc::extract_untrimmed_bevel_faces).
            recipe = _build_bevel_recipe(base) if base else None
            replay_recipe = (recipe if recipe is not None
                             else _build_bevel_recipe(occt.native_master_recipe(operand)))
            result = occt.from_recipe(replay_recipe)
            if not occt.is_valid(result) or occt.face_count(result) < 1:
                _decline("the untrimmed bevel surfaces were invalid")
                return None
        else:
            result = occt.bevel_edges(operand, size, indices, chamfer=chamfer,
                                      edge_radii=radii, edge_endpoints=edge_endpoints)
            if not occt.is_airtight(result):
                _decline("the beveled result was not airtight")
                return None
            recipe = _build_bevel_recipe(base) if base else None
        proxy = _proxy_from_occt(result)
        if recipe is not None and not k.record_recipe(proxy, recipe):
            raise ValueError("could not persist the bevel recipe")
    except Exception as e:  # noqa: BLE001
        _decline(f"{type(e).__name__}: {e}")
        return None
    _decline(None)
    k.register_master(proxy, result)
    return proxy


def boolean_occt(geom_a, geom_b, operation):
    """An ANALYTIC, AIRTIGHT boolean via OpenCASCADE, or None if not possible.

    Returns the display proxy with its analytic master registered, so the document draws a
    mesh and MEASURES, BOOLEANS and EXPORTS the real surfaces. Returns None -- rather than
    approximating -- when either operand has no master and no rebuildable recipe, which is
    how the caller knows to fall back and SAY it fell back.

    against the mesh route it replaces (box 4x4x4, cylinder r=1.5 through it):

        operation      mesh route                    OCCT
        UNION          514 faces, IsSolid=False      9 faces {PLANE:8, CYLINDER:1}, airtight
        DIFFERENCE     304 faces, IsSolid=False      7 faces {PLANE:6, CYLINDER:1}, airtight
        INTERSECT      354 faces                     3 faces {PLANE:2, CYLINDER:1}, airtight

    and the INTERSECT volume is 28.2743 = pi * 1.5^2 * 4 exactly.
    """
    occt = _occt()
    if occt is None:
        _decline("the analytic kernel is unavailable")
        return None
    op = _OCCT_OPS.get(operation)
    if op is None:
        _decline(f"unknown boolean operation {operation!r}")
        return None
    a, why_a = _occt_operand_or_reason(geom_a)
    if a is None:
        _decline(f"operand A {why_a}")
        return None
    b, why_b = _occt_operand_or_reason(geom_b)
    if b is None:
        _decline(f"operand B {why_b}")
        return None
    try:
        result = occt.boolean(a, b, op)
        # A boolean that SPLITS its operand into several pieces is a legitimate the reference CAD application
        # outcome (BooleanDifference can cut one object into two) that this document model
        # cannot hold yet. subtracting a sphere of r=2 from a cylinder of r=1.5
        # severs it, giving 2 solids, 14 faces {PLANE:11, SPHERE:2, CYLINDER:1}.
        #
        # Falling back to the mesh route here would be the worst of the options: it would
        # hand back a FACETED two-piece blob and call it done. So this is refused BY NAME
        # by name instead of declining into an approximation.
        pieces = occt.solid_count(result)
        if occt.is_valid(result) and pieces > 1:
            raise ValueError(
                f"Boolean{operation.title()}: the result is {pieces} separate solids; "
                f"multiple results are not implemented yet. The analytic result exists "
                f"and is correct -- what is missing is adding several objects to the "
                f"document at once")
        if not occt.is_airtight(result):
            # Refuse a leaky result outright. This is the defect the mesh route shipped
            # silently (UNION and DIFFERENCE both came back IsSolid=False), and an open
            # solid cannot be manufactured.
            _decline("the OCCT result was not airtight")
            return None
        proxy = _proxy_from_occt(result)
    except ValueError:
        # A named refusal must reach the user, not turn into a silent mesh fallback.
        raise
    except Exception as e:  # noqa: BLE001
        # Declining is legitimate (the caller falls back and says so), but declining for a
        # reason nobody can see is how the original defect stayed hidden for months. The
        # Record the reason so callers can explain why the exact route declined.
        _decline(f"{type(e).__name__}: {e}")
        return None
    _decline(None)
    k = _kernel()
    k.register_master(proxy, result)
    # record the CONSTRUCTION TREE as well, so this solid can rebuild itself after a
    # save and reload. Masters are process-local on purpose; the recipe is what persists.
    ra, rb = k.recipe_of(geom_a), k.recipe_of(geom_b)
    if ra and rb:
        # The RECIPE speaks the kernel's name (INTERSECTION); recording the command's
        # INTERSECT made every intersection unreplayable after a reload (audit gate 7).
        k.record_recipe(proxy, {"kind": "boolean", "op": _OCCT_OPS.get(operation, operation),
                                "a": ra, "b": rb})
    return proxy


def boolean_breps(geom_a, geom_b, operation):
    """Exact plural boolean; never approximate or discard disconnected components.

    Each component owns an exact native_master recipe snapshot, not a transient
    index into a replayed boolean. Single-result callers retain boolean_brep.
    Python only adapts OCCT and document-proxy APIs.
    """
    occt = _occt()
    if occt is None:
        _decline("the analytic kernel is unavailable")
        raise ExactBooleanRefused("the analytic kernel is unavailable")
    op = _OCCT_OPS.get(operation)
    if op is None:
        raise RuntimeError(f"unknown boolean operation {operation!r}")

    def operand(geometry, label):
        items = list(geometry) if isinstance(geometry, (list, tuple)) else [geometry]
        if not items:
            raise ExactBooleanRefused(f"operand {label} is empty")
        shapes = []
        for index, item in enumerate(items):
            shape, why = _occt_operand_or_reason(item)
            if shape is None:
                name = label if len(items) == 1 else f"{label}[{index}]"
                _decline(f"operand {name} {why}")
                raise ExactBooleanRefused(f"operand {name} {why}")
            shapes.append(shape)
        return shapes[0] if len(shapes) == 1 else occt.compound(shapes)

    a, b = operand(geom_a, "A"), operand(geom_b, "B")
    k = _kernel()
    proxies = []
    try:
        # Preserve the exact builder topology. Same-domain unification is not
        # a command option here and can change trimmed surfaces in valid shapes.
        solids = occt.solid_components(occt.boolean(a, b, op, merge_coplanar=False))
        for solid in solids:
            # Snapshot BEFORE tessellating the display; no ordinal replay or shared compound.
            recipe = occt.native_master_recipe(solid)
            proxy = _proxy_from_occt(solid)
            if not k.record_recipe(proxy, recipe):
                raise RuntimeError("could not persist the exact boolean component recipe")
            k.register_master(proxy, solid)
            proxies.append(proxy)
    except Exception as exc:
        for proxy in proxies:
            k.discard_master_binding(k.master_key_of(proxy), k.master_of(proxy))
        _decline(f"{type(exc).__name__}: {exc}")
        raise RuntimeError(f"exact boolean refused: {exc}") from exc
    _decline(None)
    return proxies


class ExactBooleanRefused(RuntimeError):
    """A solid boolean that cannot be computed EXACTLY, refused by name.

    There is no approximate route behind this. The former Blender mesh-solver fallback
    produced a faceted, usually leaky solid (514 faces, `IsSolid=False` for a box UNION a
    cylinder) and was removed rather than ported: a solid boolean is exact or it does not
    happen. The message always names the operand and the analytic route's reason
    (`last_occt_decline`), and nothing has been added to or removed from the document.
    """

    def __init__(self, reason):
        self.reason = str(reason)
        super().__init__(f"exact boolean refused: {self.reason}")


def boolean_brep(geom_a, geom_b, operation: str) -> r3.Brep:
    """Boolean of two solids, ANALYTIC via OpenCASCADE, or :class:`ExactBooleanRefused`.

    ``operation`` is one of ``"UNION" | "DIFFERENCE" | "INTERSECT"`` (Blender's
    modifier enum values). Returns the display PROXY of the result, with its analytic
    master registered (`kernel.master_of`) and, when both operands carry recipes, the
    boolean recipe tree recorded, so it rebuilds after save and reload.

    Both operands must carry a registered master or a rebuildable recipe. A box unioned
    with a cylinder is 9 faces {PLANE: 8, CYLINDER: 1}, verified airtight. When either
    operand has neither (an untracked brep with no construction history), or the kernel
    declines, this raises :class:`ExactBooleanRefused` with the operand and the reason.
    It NEVER tessellates the operands and booleans the facets: that route was removed.
    """
    valid = ("UNION", "DIFFERENCE", "INTERSECT")
    if operation not in valid:
        raise ValueError(
            f"boolean operation {operation!r} unknown; use one of {valid} "
            f"(Blender's modifier enum values -- note 'INTERSECT', not 'INTERSECTION')")
    analytic = boolean_occt(geom_a, geom_b, operation)
    if analytic is None:
        raise ExactBooleanRefused(last_occt_decline() or "the analytic boolean declined")
    return analytic


# ---------------------------------------------------------------------------
# Cap -- close PLANAR open boundary loops to make a closed solid.
#
# the walls: Extrusion already caps; the pure-brep route is
# impossible (no CapPlanarHoles/JoinBreps/Trims/Loops/Valence); r3.Mesh has no
# weld. So, like booleans, Cap goes through bmesh: weld, read the NAKED boundary
# loops bmesh hands us (edge.is_boundary -- the step rhino3dm cannot do),
# triangulate each PLANAR loop with the pure tessellate.ear_clip, and CreateFromMesh
# -> a closed solid. A non-planar loop is left open and reported (the explicit-refusal policy).
# ---------------------------------------------------------------------------

class CapResult:
    """The outcome of:func:`cap_planar_holes`.

    * ``brep``    -- the (possibly) capped Brep.
    * ``capped``  -- how many planar holes were closed.
    * ``warning`` -- non-empty when something was left open or the input was
      already solid, saying why (the explicit-refusal policy: a refusal/limitation must be audible).
    """

    __slots__ = ("brep", "capped", "warning")

    def __init__(self, brep, capped=0, warning=""):
        self.brep = brep
        self.capped = capped
        self.warning = warning

    def __repr__(self):  # pragma: no cover - debugging aid
        w = f" WARNING: {self.warning}" if self.warning else ""
        return f"CapResult(capped={self.capped}){w}"


def cap_planar_holes(geom, tolerance: float = 1e-6):
    """Close the PLANAR open boundary loops of a brep, returning a:class:`CapResult`.

    ANALYTIC FIRST. The mesh path below rebuilds the ENTIRE brep through a mesh, so
    capping a 1-curved-face open cylinder returned 212 facet-like faces -- it destroyed the
    curved wall in order to add two lids. OCCT caps only the lids: a pipe becomes
    `{TORUS: 1, PLANE: 2}`. The mesh path remains as an AUDIBLE fallback for a brep with no
    master and no recipe, where there is simply nothing for the kernel to work from.

    An already-closed solid is returned unchanged (with a note); a brep with no
    open boundary is refused (ValueError). Each open boundary loop whose vertices
    are coplanar to `tolerance` is triangulated and closed; a NON-planar loop is
    left open and reported in `.warning` rather than approximated with a flat patch.
    """
    import bmesh

    if bool(getattr(geom, "IsSolid", False)):
        return CapResult(geom, capped=0, warning="already a closed solid; unchanged")
    analytic = cap_planar_holes_occt(geom, tolerance=tolerance)
    if analytic is not None:
        return CapResult(analytic, capped=1, warning="")
    k = _kernel()
    if k.master_of(geom) is not None or k.recipe_of(geom):
        raise ValueError("cap: exact closure refused; no faceted fallback: " + str(last_occt_decline()))
    try:
        from . import tessellate
    except ImportError:  # support direct-file loading outside the package
        import tessellate

    bm = _welded_brep_mesh(geom)
    try:
        loops = _boundary_loops(bm)
        if not loops:
            raise ValueError("cap: the brep has no open boundary loop to close")
        capped = 0
        left_open = 0
        for loop in loops:
            pts = [(v.co.x, v.co.y, v.co.z) for v in loop]
            plane = _loop_plane(pts, tessellate)
            if plane is None or not _loop_coplanar(pts, plane, tolerance):
                left_open += 1
                continue
            origin, uax, vax, _n = plane
            poly2d = tessellate.project_to_plane(pts, origin, uax, vax)
            tris = tessellate.ear_clip(poly2d)
            if len(tris) != len(pts) - 2:        # triangulation incomplete -> honest
                left_open += 1
                continue
            for (i, j, k) in tris:
                try:
                    bm.faces.new([loop[i], loop[j], loop[k]])
                except ValueError:
                    pass                         # face already exists (shared edge)
            capped += 1
        if capped == 0:
            raise ValueError(
                "cap: no PLANAR hole to close (every open loop is non-planar)")
        bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
        mesh = _bmesh_to_narwhal_mesh(bm)
    finally:
        bm.free()
    brep = r3.Brep.CreateFromMesh(mesh, False)
    if brep is None or len(brep.Faces) == 0:
        raise ValueError("cap: CreateFromMesh returned an empty brep")
    warning = "" if left_open == 0 else \
        f"{left_open} non-planar boundary loop(s) left open"
    return CapResult(brep, capped=capped, warning=warning)


def _boundary_loops(bm):
    """Ordered vertex loops of the mesh's NAKED (boundary) edges -- the open holes.

    bmesh gives naked edges directly via `edge.is_boundary`, the step rhino3dm's
    brep API cannot do (no Valence/AdjacentFaces). Each boundary vertex joins
    exactly two boundary edges on a manifold border, so the loops are walked by
    following unvisited boundary neighbours.
    """
    adj = {}
    for e in bm.edges:
        if not e.is_boundary:
            continue
        a, b = e.verts
        adj.setdefault(a.index, []).append(b)
        adj.setdefault(b.index, []).append(a)
    visited = set()
    loops = []
    for start_idx in list(adj):
        if start_idx in visited:
            continue
        loop = []
        cur = None
        for e in bm.edges:
            if e.is_boundary and (e.verts[0].index == start_idx
                                  or e.verts[1].index == start_idx):
                cur = e.verts[0] if e.verts[0].index == start_idx else e.verts[1]
                break
        prev_idx = None
        while cur is not None and cur.index not in visited:
            visited.add(cur.index)
            loop.append(cur)
            nxt = None
            for w in adj.get(cur.index, ()):
                if w.index != prev_idx and w.index not in visited:
                    nxt = w
                    break
            prev_idx = cur.index
            cur = nxt
        if len(loop) >= 3:
            loops.append(loop)
    return loops


def _loop_plane(pts, tessellate):
    """(origin, u_axis, v_axis, normal) best-fit plane of a loop via Newell's
    method (exact normal for a planar loop), or None if degenerate."""
    nx = ny = nz = 0.0
    cx = cy = cz = 0.0
    m = len(pts)
    for i in range(m):
        x0, y0, z0 = pts[i]
        x1, y1, z1 = pts[(i + 1) % m]
        nx += (y0 - y1) * (z0 + z1)
        ny += (z0 - z1) * (x0 + x1)
        nz += (x0 - x1) * (y0 + y1)
        cx += x0
        cy += y0
        cz += z0
    ln = math.sqrt(nx * nx + ny * ny + nz * nz)
    if ln < 1e-12:
        return None
    normal = (nx / ln, ny / ln, nz / ln)
    origin = (cx / m, cy / m, cz / m)
    uax, vax = tessellate.plane_basis(normal)
    return origin, uax, vax, normal


def _loop_coplanar(pts, plane, tolerance):
    origin, _u, _v, n = plane
    for p in pts:
        d = (p[0] - origin[0]) * n[0] + (p[1] - origin[1]) * n[1] \
            + (p[2] - origin[2]) * n[2]
        if abs(d) > tolerance:
            return False
    return True


def _bmesh_to_narwhal_mesh(bm):
    """A rhino3dm Mesh from a bmesh, fan-triangulating any n-gon (as booleans do)."""
    mesh = r3.Mesh()
    for v in bm.verts:
        mesh.Vertices.Add(v.co.x, v.co.y, v.co.z)
    for f in bm.faces:
        idx = [v.index for v in f.verts]
        if len(idx) == 3:
            mesh.Faces.AddFace(*idx)
        elif len(idx) == 4:
            mesh.Faces.AddFace(*idx)
        else:
            for k in range(1, len(idx) - 1):
                mesh.Faces.AddFace(idx[0], idx[k], idx[k + 1])
    return mesh


# ---------------------------------------------------------------------------
# Object snaps: real geometry -> the neutral records the snap engine consumes
#
# `osnap.py` is deliberately pure (no rhino3dm, no bpy) so every snap rule
# is unit-testable against hand-built inputs. This is the adapter: it knows the
# rhino3dm API, and produces `osnap.SnapTarget` records.
#
# Every API used here was probed against rhino3dm 8.35.0 rather than assumed:
#   curve.TryGetCircle / TryGetArc / TryGetEllipse  -> object or None
#   curve.IsPolyline + TryGetPolyline                 -> a Polyline of Point3d
#   curve.PointAtStart / PointAtEnd / IsClosed
#   brep.Edges  -> BrepEdgeList of BrepEdge, each of which IS a curve
#   brep.Vertices -> the corner points
#   r3.Point.Location
# ---------------------------------------------------------------------------

#: How densely a curve is sampled for snapping. `Near` and `Quad` read these
#: samples, so too coarse a sample visibly mis-places a snap on a tight arc.
SNAP_SAMPLES = 128


def _xyz(p):
    """A rhino3dm Point3d -> a plain tuple (the snap engine takes only tuples)."""
    return (p.X, p.Y, p.Z)


def _curve_center(curve, corners, closed):
    """The `Cen` snap point for a curve, or None.

    The documented cases (the command behavior, "Center (Cen)"):
      * "The center point of an exact or approximate circle, ellipse, or arc."
      * "The average coordinates of the corners of a closed planar polyline."
    Anything else has no centre, and None says so rather than inventing one.
    """
    for getter in ("TryGetCircle", "TryGetArc", "TryGetEllipse"):
        fn = getattr(curve, getter, None)
        if fn is None:
            continue
        try:
            shape = fn()
        except Exception:  # noqa: BLE001 - rhino3dm raises on some degenerate curves
            continue
        if shape is None:
            continue
        # Circle/Ellipse expose Center; Arc exposes it via its Plane origin.
        center = getattr(shape, "Center", None)
        if center is not None:
            return _xyz(center)
        plane = getattr(shape, "Plane", None)
        if plane is not None and getattr(plane, "Origin", None) is not None:
            return _xyz(plane.Origin)

    if closed and len(corners) >= 3:
        # a closed polyline repeats its first point last; averaging with the
        # duplicate would bias the centre toward that corner
        pts = list(corners)
        if len(pts) > 1 and math.dist(pts[0], pts[-1]) < 1e-9:
            pts = pts[:-1]
        if not pts:
            return None
        n = float(len(pts))
        return (sum(p[0] for p in pts) / n,
                sum(p[1] for p in pts) / n,
                sum(p[2] for p in pts) / n)
    return None


def curve_snap_target(curve, name="", samples=SNAP_SAMPLES, brep=None):
    """One curve -> an `osnap.SnapTarget`, or None if it cannot be read.

    A Brep's edge needs its `brep` (a `native_nearest.BrepRecord`) for its samples.

    `vertices` is what the `End` snap uses, and the help is specific about what
    that includes: "the end of a curve,... interior vertices of polylines and
    joined curves, the seam point on closed curves". So a polyline contributes
    every vertex, and a smooth curve just its two ends.
    """
    from . import native_nearest, osnap

    # Sampled in Rust only, bit-identical to `PointAt` at the same parameters (NurbsCurve,
    # LineCurve, PolylineCurve, PolyCurve, ArcCurve, BrepEdge). MEASURED (i7-9700K): a circle's
    # target took 0.85 ms through PointAt, 0.19 ms through Rust; a line 0.82 -> 0.05 ms; a
    # Rectangle 0.89 -> 0.11 ms; a joined line, polyline and cubic 0.86 -> 0.09 ms.
    try:
        pts = native_nearest.sample(curve, samples, brep=brep)
    except (native_nearest.SampleRefused, native_nearest.NearestInputError):
        return None     # refused by name: this curve offers no target (never PointAt)
    if not pts:
        return None

    closed = bool(getattr(curve, "IsClosed", False))

    corners = []
    try:
        if curve.IsPolyline():
            poly = curve.TryGetPolyline()
            if poly is not None:
                corners = [_xyz(p) for p in poly]
    except Exception:  # noqa: BLE001
        corners = []
    if not corners:
        try:
            corners = [_xyz(curve.PointAtStart), _xyz(curve.PointAtEnd)]
        except Exception:  # noqa: BLE001
            corners = [pts[0], pts[-1]]

    # A closed curve's start and end coincide -- that single location is the seam,
    # and offering it twice would make it win ties against real vertices.
    if len(corners) > 1 and math.dist(corners[0], corners[-1]) < 1e-9:
        corners = corners[:-1]

    # every coordinate above is already a Python float (rhino3dm's X/Y/Z, or sums of
    # them), so the engine's per-coordinate normalisation is skipped
    return osnap.SnapTarget.from_floats(pts, corners,
                                        center=_curve_center(curve, corners, closed),
                                        closed=closed, name=name, curve=curve)


def _polycurve_snap_targets(polycurve, name="", samples=SNAP_SAMPLES):
    """One target per exact PolyCurve leaf, recursively, in source order.

    This adapter stays in Python because its leaves are rhino3dm/openNURBS objects,
    which Rust cannot call. Each leaf still uses the existing curve adapter, so its
    exact endpoints, sampled midpoint and exact-curve Near behavior stay unchanged.
    """
    try:
        count = int(polycurve.SegmentCount)
    except Exception:  # noqa: BLE001
        return []

    out = []
    for i in range(count):
        try:
            segment = polycurve.SegmentCurve(i)
        except Exception:  # noqa: BLE001
            continue
        if isinstance(segment, r3.PolyCurve):
            out.extend(_polycurve_snap_targets(segment, name=name, samples=samples))
            continue
        if segment is None:
            continue
        target = curve_snap_target(segment, name=name, samples=samples)
        if target is not None:
            out.append(target)
    return out


def _analytic_snap_curves(geom):
    """Master boundary edges plus exact snap-only legacy crease isocurves.

    Creases are NOT inserted in ExtractWireframe's edge map and receive no edge
    IDs. Their temporary curve tag distinguishes them from editable topology.
    """
    curves, source = extract_wireframe(geom)
    if source != "master":
        raise ValueError("analytic snap edges are unavailable for this solid")
    master = _kernel().master_of(geom)
    for record in _occt().extrusion_crease_curves(master):
        curve = curve_from_recipe(record)
        curve.SetUserString("Narwhal3D:SnapFeature", "crease-isocurve")
        curves.append(curve)
    return curves


def geometry_snap_targets(geom, name="", samples=SNAP_SAMPLES):
    """Every `osnap.SnapTarget` one piece of geometry offers.

    A Brep contributes one target per EDGE, so `End` reaches a box's corners and
    `Mid`/`Near` reach its edges -- which is what makes solids snappable at all.
    Geometry we cannot snap to yet (meshes, SubD) returns an empty list rather
    than a wrong one.
    """
    from . import osnap

    if geom is None:
        return []

    # a point object -- the `Point` snap's target
    location = getattr(geom, "Location", None)
    if location is not None and hasattr(location, "X"):
        return [osnap.SnapTarget.point(_xyz(location), name=name)]

    # A master-backed Brep may contain display triangles. Even an exact proxy
    # is subordinate to its master. Reuse the exact OCCT -> openNURBS edge
    # conversion; all scoring/search stays
    # in the existing native selection/nearest engines. No new numerical fallback.
    if _kernel().master_of(geom) is not None:
        return [target for curve in _analytic_snap_curves(geom)
                if (target := curve_snap_target(curve, name=name, samples=samples))
                is not None]

    # Native extrusion objects expose their exact boundary through ToBrep, not Edges.
    if isinstance(geom, r3.Extrusion):
        geom = geom.ToBrep(True)

    # a Brep: snap to its edges (and therefore its corners)
    edges = getattr(geom, "Edges", None)
    if edges is not None:
        out = []
        try:
            count = len(edges)
        except Exception:  # noqa: BLE001
            count = 0
        record = _native_nearest().BrepRecord(geom)
        for i in range(count):
            try:
                target = curve_snap_target(edges[i], name=name, samples=samples, brep=record)
            except Exception:  # noqa: BLE001
                target = None
            if target is not None:
                out.append(target)
        return out

    # a joined curve: each exact leaf is its own target, so Mid reaches every
    # segment and End reaches the interior joined vertices.
    if isinstance(geom, r3.PolyCurve):
        return _polycurve_snap_targets(geom, name=name, samples=samples)

    # any other curve
    if hasattr(geom, "Domain") and hasattr(geom, "PointAt"):
        target = curve_snap_target(geom, name=name, samples=samples)
        return [target] if target is not None else []

    return []


# ---------------------------------------------------------------------------
# Gumball transforms
#
# The Gumball's drag math is decided in the pure `gumball` module; these turn its
# answers into the rhino3dm Transforms `_apply_transform_to_selection` bakes into
# the document. Kept here because this is the only module that may touch r3.
#
# All three constructors were VERIFIED present in rhino3dm 8.35.0 (probed, not
# recalled):
#   Transform.Translation(Vector3d)
#   Transform.Rotation(angleRadians, Vector3d axis, Point3d center)
#   Transform.Scale(Plane, x, y, z)   <- the plane overload, which is what makes
#                                        a ONE-dimensional scale possible at all
# ---------------------------------------------------------------------------

def translation_xform(delta):
    """Translate by the world vector `delta`."""
    return r3.Transform.Translation(
        r3.Vector3d(float(delta[0]), float(delta[1]), float(delta[2])))


def rotation_xform(angle_radians, axis, center):
    """Rotate `angle_radians` about `axis`, through `center`.

    Right-handed about `axis`, matching `gumball.rotate_angle`'s sign convention,
    so dragging an arc the way it is drawn turns the object the same way.
    """
    return r3.Transform.Rotation(
        float(angle_radians),
        r3.Vector3d(float(axis[0]), float(axis[1]), float(axis[2])),
        r3.Point3d(float(center[0]), float(center[1]), float(center[2])))


def _perpendicular(axis):
    """Any unit vector perpendicular to `axis`.

    Cross with whichever world axis `axis` is *least* aligned to, so the result is
    never near-degenerate (crossing with a fixed axis fails when `axis` happens to
    be that axis -- the classic trap here).
    """
    ax, ay, az = (abs(axis[0]), abs(axis[1]), abs(axis[2]))
    if ax <= ay and ax <= az:
        other = (1.0, 0.0, 0.0)
    elif ay <= az:
        other = (0.0, 1.0, 0.0)
    else:
        other = (0.0, 0.0, 1.0)
    x = axis[1] * other[2] - axis[2] * other[1]
    y = axis[2] * other[0] - axis[0] * other[2]
    z = axis[0] * other[1] - axis[1] * other[0]
    n = (x * x + y * y + z * z) ** 0.5
    if n < 1e-12:
        return (0.0, 1.0, 0.0)
    return (x / n, y / n, z / n)


def scale_1d_xform(factor, axis, center):
    """Scale by `factor` along `axis` ONLY, anchored at `center`.

    the reference CAD application's Gumball Scale1D: "Drag a scale handle to scale in one dimension along
    the arrow. The Gumball origin is the base point of scaling."

    rhino3dm has no one-dimensional scale entry point, but `Transform.Scale` has a
    **plane** overload, so a plane whose x axis IS the scaling axis with factors
    ``(factor, 1, 1)`` is exactly a 1-D scale along that axis -- and it works for
    an arbitrary axis, not just the world ones.
    """
    u = _perpendicular(axis)
    plane = r3.Plane(
        r3.Point3d(float(center[0]), float(center[1]), float(center[2])),
        r3.Vector3d(float(axis[0]), float(axis[1]), float(axis[2])),
        r3.Vector3d(u[0], u[1], u[2]))
    return r3.Transform.Scale(plane, float(factor), 1.0, 1.0)


def scale_2d_xform(factor, axis_a, axis_b, center):
    """Scale by `factor` in the PLANE spanned by `axis_a`/`axis_b`, anchored at `center`.

    the reference CAD application's Gumball Scale2D, reached by Shift-dragging a Move-2D handle:
    "Drag with Shift to re-size the object in two axes with the same scale. The
    Gumball origin is the base point of scaling" (the command behavior).

    Built the same way as:func:`scale_1d_xform`: `Transform.Scale`'s **plane**
    overload scales along the plane's own x/y/z, so a plane whose x and y are the
    two chosen axes with factors ``(factor, factor, 1)`` scales in that plane and
    leaves the normal direction alone. That is what "two axes with the same scale"
    means, and it works for an arbitrary pair of axes, not just world ones.
    """
    plane = r3.Plane(
        r3.Point3d(float(center[0]), float(center[1]), float(center[2])),
        r3.Vector3d(float(axis_a[0]), float(axis_a[1]), float(axis_a[2])),
        r3.Vector3d(float(axis_b[0]), float(axis_b[1]), float(axis_b[2])))
    return r3.Transform.Scale(plane, float(factor), float(factor), 1.0)


def scale_3d_xform(factor, center):
    """Uniform scale by `factor` about `center`.

    the reference CAD application's Gumball Scale3D, reached by Shift-dragging a scale handle: "Drag with
    Shift to scale the object in three dimensions" (the command behavior). The
    Gumball origin is the base point, as it is for Scale1D.

    `Transform.Scale(Point3d, double)` is the uniform overload, so no plane is
    needed here -- a uniform scale has no preferred direction.
    """
    return r3.Transform.Scale(
        r3.Point3d(float(center[0]), float(center[1]), float(center[2])),
        float(factor))


# ---------------------------------------------------------------------------
# Control points: two different shapes in rhino3dm
#
# `NurbsCurve` exposes `.Points[i]` as a **Point4d** whose X/Y/Z are WEIGHTED, and
# is written by item assignment.
# `PolylineCurve` -- which is what `make_polyline(degree=1)` returns, so every
# Polyline AND every Rectangle -- has no `.Points` at all: it uses `PointCount`,
# `Point(i)` and `SetPoint(i, Point3d)`, with no weights.
#
# Reading only the NurbsCurve representation omits polyline and rectangle control
# points. Both curve shapes are readable and writable through the shared accessors below.
# ---------------------------------------------------------------------------

def _is_polyline_shape(geom):
    """True for the `PointCount`/`Point(i)` flavour (PolylineCurve)."""
    return (getattr(geom, "Points", None) is None
            and hasattr(geom, "PointCount") and hasattr(geom, "Point"))


def _periodic_wrap(geom):
    """How many trailing control points of a PERIODIC curve are copies of its first.

    A periodic degree-d NURBS curve stores its first d control points again at the end;
    this wrap makes the seam smooth. The copies are not separate grips. Showing and moving
    them independently would tear the seam. Returns 0 for non-periodic geometry.
    """
    try:
        if not bool(getattr(geom, "IsPeriodic", False)):
            return 0
        return int(geom.Degree)
    except Exception:  # noqa: BLE001
        return 0


# ---------------------------------------------------------------------------
# Control points for joined curves
#
# A joined non-linear curve is an ``r3.PolyCurve`` without a direct ``Points`` collection.
# The accessors below expose each editable segment's control points.
#
# (rhino3dm 8.35): `PolyCurve.SegmentCurve(i)` returns a LIVE handle -- an edit
# through it persists in the polycurve, through a NESTED polycurve too, and in a document
# object (`fobj.Geometry`). The leaves this app makes are NurbsCurve (`Points[j]`),
# PolylineCurve (`SetPoint`) and LineCurve (`SetStartPoint`/`SetEndPoint`, which return
# True). An `ArcCurve` cannot even be constructed in rhino3dm, and its control points are
# not stored, so a polycurve holding any other leaf type reports NO grips rather than
# offering points it cannot move.
# ---------------------------------------------------------------------------

#: Two segment ends closer than this are ONE joint (one grip). `PolyCurve.Append`
#: snaps a joined end exactly (a 0.004 gap within Join's tolerance came back
#: 0), so anything joined is coincident to rounding.
POLYCURVE_JOINT_TOL = 1e-9


def _polycurve_leaves(geom):
    """The polycurve's single segments in order, flattening nested polycurves (live
    handles), or None if any leaf is a type whose points cannot be edited in place."""
    out = []
    try:
        n = int(geom.SegmentCount)
    except Exception:  # noqa: BLE001
        return None
    for i in range(n):
        seg = geom.SegmentCurve(i)
        if isinstance(seg, r3.PolyCurve):
            sub = _polycurve_leaves(seg)
            if sub is None:
                return None
            out.extend(sub)
        elif isinstance(seg, (r3.NurbsCurve, r3.PolylineCurve, r3.LineCurve)):
            out.append(seg)
        else:
            return None
    return out


def _leaf_points(leaf):
    if isinstance(leaf, r3.LineCurve):
        a, b = leaf.PointAtStart, leaf.PointAtEnd
        return [(a.X, a.Y, a.Z), (b.X, b.Y, b.Z)]
    if isinstance(leaf, r3.PolylineCurve):
        out = []
        for j in range(int(leaf.PointCount)):
            p = leaf.Point(j)               # ONE wrapper per point (it was built 3 times)
            out.append((p.X, p.Y, p.Z))
        return out
    return _nurbs_points(leaf)


def _nurbs_points(curve, count=None):
    """Every control point location of a NurbsCurve (the first `count`), weights divided
    out -- the same values as `control_point_location(curve.Points, j)` for each j.

    The homogeneous points come from ONE `nurbs_data.arrays` call. Reading them through
    `curve.Points` costs five pybind calls per point (the point and its X, Y, Z, W).
    MEASURED (i7-9700K): a 200-point curve 1.38 ms -> 0.17 ms, 4 points 33 -> 31 us."""
    try:
        from . import nurbs_data
    except ImportError:          # loaded standalone (tests / probes)
        import nurbs_data
    cvs = nurbs_data.arrays(curve)[3]
    n = len(cvs) // 4 if count is None else count
    out = []
    for j in range(0, 4 * n, 4):
        w = cvs[j + 3] or 1.0
        out.append((cvs[j] / w, cvs[j + 1] / w, cvs[j + 2] / w))
    return out


def _polycurve_grips(geom):
    """``(leaves, grips)`` -- each grip a list of ``(leaf index, point index)`` that are ONE
    point: a joint between consecutive segments is shared, and so is a closed curve's seam.
    None when the polycurve holds a leaf that cannot be edited."""
    got = _polycurve_table(geom)
    return None if got is None else got[:2]


#: Grip tables kept for ONE drag: ``{"token": drag, "on": depth, "tables": {id: (geom,
#: table)}}``. MEASURED (a live drag of a joined curve, py-spy): every mouse event
#: re-read every leaf of the dragged PolyCurve two or three times (the grip test, the
#: edit, the grip markers) -- a 108-segment curve parsed 214 leaves per event. A table is
#: reused only inside `grip_table_scope` with the SAME drag token, for the SAME wrapper
#: (held, so its id cannot be reused); every grip edit drops every other entry and
#: re-reads the leaves it wrote, so the cached points are the document's points.
_GRIP_TABLES = {"token": None, "on": 0, "tables": {}}


class grip_table_scope:
    """``with grip_table_scope(drag):`` -- reuse PolyCurve grip tables for this drag.

    `drag` is the caller's drag-state object, compared by identity: a new drag (or
    None) starts from an empty cache, so nothing outlives the drag that read it."""

    def __init__(self, token):
        self.token = token

    def __enter__(self):
        c = _GRIP_TABLES
        if self.token is None or c["token"] is not self.token:
            c["tables"] = {}
            c["token"] = self.token
        if self.token is not None:
            c["on"] += 1
        return self

    def __exit__(self, *exc):
        if self.token is not None:
            _GRIP_TABLES["on"] -= 1
        return False


def _grip_tables_edited(geom, table):
    """`geom`'s grips were just written: keep only its (refreshed) table."""
    c = _GRIP_TABLES
    c["tables"] = {}
    if c["on"] > 0 and table is not None:
        c["tables"][id(geom)] = (geom, table)


def _polycurve_table(geom):
    """`_polycurve_grips` plus each leaf's points: ``(leaves, grips, leaf_points)``, every
    leaf read exactly ONCE -- `control_points` needs the points the grip table was built
    from, and re-reading them doubled the cost of selecting a big file's curves.

    Inside a `grip_table_scope` the table is reused for the same wrapper (see
    `_GRIP_TABLES`). Callers must not mutate it."""
    c = _GRIP_TABLES
    if c["on"] > 0:
        hit = c["tables"].get(id(geom))
        if hit is not None and hit[0] is geom:
            return hit[1]
    got = _polycurve_table_read(geom)
    if c["on"] > 0 and got is not None:
        c["tables"][id(geom)] = (geom, got)
    return got


def _polycurve_table_read(geom):
    leaves = _polycurve_leaves(geom)
    if not leaves:
        return None
    grips = []
    # each leaf's points read ONCE (they were re-read for every joint test)
    leaf_pts = [_leaf_points(leaf) for leaf in leaves]
    for k, pts in enumerate(leaf_pts):
        for j, p in enumerate(pts):
            if j == 0 and grips:
                last_k, last_j = grips[-1][-1]
                prev = leaf_pts[last_k][last_j]
                if math.dist(prev, p) <= POLYCURVE_JOINT_TOL:
                    grips[-1].append((k, 0))
                    continue
            grips.append([(k, j)])
    if len(grips) > 1:
        first = leaf_pts[grips[0][0][0]][grips[0][0][1]]
        lk, lj = grips[-1][0]
        if math.dist(first, leaf_pts[lk][lj]) <= POLYCURVE_JOINT_TOL:
            grips[0].extend(grips.pop())        # closed: the seam is ONE grip
    return leaves, grips, leaf_pts


def _set_leaf_point(leaf, j, x, y, z):
    if isinstance(leaf, r3.LineCurve):
        p = r3.Point3d(x, y, z)
        return bool(leaf.SetStartPoint(p) if j == 0 else leaf.SetEndPoint(p))
    if isinstance(leaf, r3.PolylineCurve):
        leaf.SetPoint(j, r3.Point3d(x, y, z))     # returns None even on success
        q = leaf.Point(j)
        return math.dist((q.X, q.Y, q.Z), (x, y, z)) < 1e-9
    w = getattr(leaf.Points[j], "W", 1.0) or 1.0
    leaf.Points[j] = r3.Point4d(x * w, y * w, z * w, w)
    return True


def control_point_count(geom):
    """How many control points `geom` has (0 when it has none we can read).

    For a PERIODIC curve, the DISTINCT ones (the wrapped copies are not counted --
    see `_periodic_wrap`). For a POLYCURVE, its segments' points numbered in
    order with each joint counted ONCE: two cubic segments of 4 points give 7."""
    if isinstance(geom, r3.PolyCurve):
        got = _polycurve_grips(geom)
        return len(got[1]) if got is not None else 0
    if isinstance(geom, r3.LineCurve):
        # a LineCurve has neither `Points` nor `PointCount`, so it read as 0
        # grips. `make_polyline` of 2 points returns a LineCurve (that is
        # what `CreateControlPointCurve` gives at degree 1). Its grips are its 2 ends.
        return 2
    pts = getattr(geom, "Points", None)
    if pts is not None:
        return _control_point_count(pts) - _periodic_wrap(geom)
    if _is_polyline_shape(geom):
        try:
            return int(geom.PointCount)
        except Exception:  # noqa: BLE001
            return 0
    return 0


def control_points(geom):
    """World control points of `geom`, or [] when it has none we can read.

    the reference CAD application's `PointsOn` "displays control points or grips of objects... used as
    'grips' on objects such as curves, surfaces, lights, hatch boundaries and
    dimensions" (the command behavior).

    **Weights matter** on the NurbsCurve shape. A control point there is a
    `Point4d`, and on a RATIONAL curve its `X`/`Y`/`Z` are the *weighted*
    coordinates -- the actual location is ``X/W``. on a circle, which
    rhino3dm builds rational: control point 1 reads ``(3.536, 3.536)`` with
    ``W = 0.7071``, and its true location is ``(5, 5)``.

    Surfaces are still NOT read: their control points form a 2-D grid with a
    different traversal. Nor are lights, hatch boundaries or dimensions, which
    the reference CAD application also gives grips to and which we do not build. `PointsOn` REPORTS those
    rather than showing an empty set as though the object had no points.
    """
    if isinstance(geom, r3.PolyCurve):
        # Read every leaf once. Asking `control_point_at` for each index rebuilds the
        # whole grip table per point, making the operation quadratic.
        got = _polycurve_table(geom)
        if got is None:
            return []
        _leaves, grips, pts = got
        return [pts[k][j] for (k, j), *_rest in grips]
    if isinstance(geom, r3.NurbsCurve):
        # one pass over ONE point list (see `_nurbs_points`), minus a periodic curve's
        # wrapped copies exactly as `control_point_count` counts them
        return _nurbs_points(geom, max(0, _control_point_count(geom.Points) - _periodic_wrap(geom)))
    if isinstance(geom, r3.PolylineCurve):
        return _leaf_points(geom)
    out = []
    for i in range(control_point_count(geom)):
        loc = control_point_at(geom, i)
        if loc is not None:
            out.append(loc)
    return out


def _control_point_count(pts):
    """How many control points a NurbsCurve point list holds."""
    try:
        return len(pts)
    except TypeError:
        return int(getattr(pts, "Count", 0) or 0)


def control_point_at(geom, index):
    """The world location of `geom`'s control point `index`, or None."""
    if isinstance(geom, r3.PolyCurve):
        got = _polycurve_grips(geom)
        if got is None or not 0 <= int(index) < len(got[1]):
            return None
        k, j = got[1][int(index)][0]
        return _leaf_points(got[0][k])[j]
    if isinstance(geom, r3.LineCurve):
        return _leaf_points(geom)[int(index)] if 0 <= int(index) < 2 else None
    pts = getattr(geom, "Points", None)
    if pts is not None:
        return control_point_location(pts, index)
    if _is_polyline_shape(geom):
        # `PolylineCurve.Point(i)` does NOT raise out of range (it returns a
        # point for -1 and for PointCount), so the range is checked here.
        if not 0 <= int(index) < control_point_count(geom):
            return None
        try:
            p = geom.Point(int(index))
            return (p.X, p.Y, p.Z)
        except Exception:  # noqa: BLE001
            return None
    return None


def control_point_location(pts, index):
    """The world location of NurbsCurve control point `index`, or None.

    Divides out the weight -- see:func:`control_points` for why that is not
    optional.
    """
    try:
        cp = pts[index]
    except Exception:  # noqa: BLE001
        return None
    # A Point4d carries the weight; be tolerant of a plain Point3d too.
    w = getattr(cp, "W", 1.0) or 1.0
    try:
        return (cp.X / w, cp.Y / w, cp.Z / w)
    except AttributeError:
        return None


def set_control_point(geom, index, location):
    """Move control point `index` of `geom` to world `location`. True on success.

    Two shapes, both * **NurbsCurve** -- rhino3dm 8.35.0 has no `NurbsCurvePointList.SetPoint`; item
      assignment is the only route (``curve.Points[i] = Point4d(...)``). Rebuilding
      the curve is NOT an alternative: `CreateControlPointCurve` discards weights,
      which would silently turn an exact circle into an approximation. The weight is
      read back and preserved, and coordinates are stored *weighted* (``x*w``) --
      writing unweighted ones into a rational curve is a silent distortion, as moving a circle's control point from ``(5, 5)`` to ``(7.07, 7.07)``.
    * **PolylineCurve** -- has `SetPoint(i, Point3d)` and no weights, so the
      location is stored as given.

    CLOSED CURVES: a clamped circle, ellipse, or closed polyline closes by making
    ``cv[0]`` and ``cv[last]`` coincident. Moving only one opens the seam, so the matching
    seam control point is moved too by ``_closed_seam_partners``. An open curve's
    ends are never joined, and periodic curves are detected and left alone.

    Surface control points are NOT editable through this function
    (`control_point_count` is 0 for a surface -- its points form a 2-D grid we do
    not traverse here), so a closed surface's coincident seam COLUMN cannot be
    dragged through it; that is a separate, un-built capability, reported not
    guessed.
    """
    index = int(index)
    if not 0 <= index < control_point_count(geom):
        # Belt-and-braces, and honestly so: rhino3dm raises IndexError for a
        # OR out-of-range index (- it does NOT wrap the way a
        # Python list would), so the try below would refuse either way. The check
        # is kept because relying on an exception for an ordinary range test reads
        # as an accident.
        return False
    x, y, z = (float(c) for c in location)
    if isinstance(geom, r3.PolyCurve):
        # EVERY segment end at this grip moves, so a joint stays joined and a
        # closed curve's seam stays closed. Only the segments that own the grip change.
        table = _polycurve_table(geom)
        leaves, grips, leaf_pts = table
        try:
            return all(_set_leaf_point(leaves[k], j, x, y, z) for k, j in grips[index])
        except Exception:  # noqa: BLE001
            return False
        finally:
            if _GRIP_TABLES["on"] > 0:
                for k in {k for k, _j in grips[index]}:
                    leaf_pts[k] = _leaf_points(leaves[k])
            _grip_tables_edited(geom, table)
    if isinstance(geom, r3.LineCurve):
        # one end moves, the other stays. Verified by reading back rather
        # than trusting the setter's return value.
        try:
            _set_leaf_point(geom, index, x, y, z)
        except Exception:  # noqa: BLE001
            return False
        return math.dist(_leaf_points(geom)[index], (x, y, z)) < 1e-9
    targets = [index] + _closed_seam_partners(geom, index)
    pts = getattr(geom, "Points", None)
    if pts is not None:
        try:
            for i in targets:
                w = getattr(pts[i], "W", 1.0) or 1.0
                pts[i] = r3.Point4d(x * w, y * w, z * w, w)
        except Exception:  # noqa: BLE001
            return False
        return True
    if _is_polyline_shape(geom):
        try:
            for i in targets:
                geom.SetPoint(i, r3.Point3d(x, y, z))
        except Exception:  # noqa: BLE001
            return False
        # `PolylineCurve.SetPoint` returns None even when it succeeds,
        # so its return value cannot be trusted -- reporting it directly claimed
        # failure on every successful move. Verify by reading the point back, which
        # is the only honest confirmation available.
        now = control_point_at(geom, index)
        return now is not None and all(abs(a - b) < 1e-9
                                       for a, b in zip(now, (x, y, z)))
    return False


def offset_control_points(geom, indices, delta):
    """Move control points `indices` of `geom` by world `delta`. Returns how many moved.

    Exactly `control_point_at` + `set_control_point` per index, with every target taken
    from the ORIGINAL positions before any is written (a closed curve's seam pair
    must not be moved twice). For a PolyCurve the grip table is built once rather than
    separately for counting, reading, and writing each index."""
    dx, dy, dz = (float(c) for c in delta)
    return map_control_points(geom, indices, lambda p: (p[0] + dx, p[1] + dy, p[2] + dz))


def map_control_points(geom, indices, fn):
    """Move each control point `indices` of `geom` to ``fn(its location)`` (a world
    point, or None to leave it). Returns how many moved. `offset_control_points` is
    the translation case; a Gumball rotate/scale of grips passes its transform."""
    if isinstance(geom, r3.PolyCurve):
        got = _polycurve_table(geom)
        if got is None:
            return 0
        leaves, grips, leaf_pts = got
        plan = []
        for index in indices:
            index = int(index)
            if not 0 <= index < len(grips):
                continue
            k, j = grips[index][0]
            target = fn(leaf_pts[k][j])
            if target is not None:
                plan.append((index, tuple(float(c) for c in target)))
        moved = 0
        written = set()
        try:
            for index, (x, y, z) in plan:
                written.update(k for k, _j in grips[index])
                try:
                    if all(_set_leaf_point(leaves[k], j, x, y, z) for k, j in grips[index]):
                        moved += 1
                except Exception:  # noqa: BLE001
                    pass
        finally:
            # a cached table must hold the document's points: re-read what was written
            if _GRIP_TABLES["on"] > 0:
                for k in written:
                    leaf_pts[k] = _leaf_points(leaves[k])
            _grip_tables_edited(geom, got)
        return moved
    plan = []
    for index in indices:
        loc = control_point_at(geom, index)
        if loc is not None:
            target = fn(loc)
            if target is not None:
                plan.append((index, target))
    return sum(1 for index, target in plan if set_control_point(geom, index, target))


def _closed_seam_partners(geom, index):
    """Indices that must move WITH `index` to keep a CLOSED curve closed.

    Empty for open curves and for interior points. A clamped closed curve
    (circle/ellipse/closed polyline) closes by making cv[0] and cv[last]
    COINCIDENT (a radius-5 circle has cv[0] == cv[8] to 1e-12); moving
    one without the other opens a seam gap and flips `IsClosed` to False. So
    moving either seam point returns the other as its partner.

    It only fires when the two are CURRENTLY coincident, so:
    * an open curve's unrelated ends are never joined (moving a line's cv[0]
      leaves cv[last] alone), and
    * a closed curve whose seam was already pulled apart is left as-is -- there is
      nothing coincident to keep together.

    PERIODIC curves wrap over the first/last `Degree` control points, not a single
    pair. That is DETECTED and left alone (only the requested point moves) rather
    than applying the clamped rule and hoping -- we build no periodic curves, so
    this is a documented gap, not silently-wrong closure logic.
    """
    try:
        if not bool(geom.IsClosed):
            return []
    except Exception:  # noqa: BLE001
        return []
    wrap = _periodic_wrap(geom)
    if wrap:
        # a periodic curve's first `wrap` points are stored again at the end; the copy
        # must move with its original or the seam tears
        n = control_point_count(geom)
        return [index + n] if index < wrap else []
    count = control_point_count(geom)
    if count < 2 or index not in (0, count - 1):
        return []
    other = count - 1 if index == 0 else 0
    a = control_point_at(geom, index)
    b = control_point_at(geom, other)
    if a is None or b is None or math.dist(a, b) >= 1e-9:
        return []
    return [other]


# ---------------------------------------------------------------------------
#  REMOVE selected control points, exactly
# ---------------------------------------------------------------------------

class _Refuse(ValueError):
    """A removal that is not done, with the reason to show the user."""


def _straight_leaf(leaf):
    """A LineCurve, a PolylineCurve, or a degree-1 NurbsCurve: its points ARE its vertices."""
    return isinstance(leaf, (r3.LineCurve, r3.PolylineCurve)) or (
        isinstance(leaf, r3.NurbsCurve) and int(leaf.Degree) == 1)


def _knots(nc):
    return [float(nc.Knots[i]) for i in range(len(nc.Knots))]


def _build_nurbs(cvs4, degree, knots, *, rational=None):
    """A NurbsCurve from WEIGHTED control points (`Point4d`s, as `Points[i]` holds them),
    a degree and rhino3dm's stored knot list (n + d - 1 values)."""
    if rational is None:
        rational = any(abs(float(p.W) - 1.0) > 1e-15 for p in cvs4)
    nc = r3.NurbsCurve(3, rational, int(degree) + 1, len(cvs4))
    for i, p in enumerate(cvs4):
        nc.Points[i] = r3.Point4d(p.X, p.Y, p.Z, p.W)
    for i, k in enumerate(knots):
        nc.Knots[i] = float(k)
    if not nc.IsValid:
        raise _Refuse("removing that point leaves an invalid curve")
    return nc


def _clamped(nc):
    k, d = _knots(nc), int(nc.Degree)
    return (len(k) >= 2 * d and all(abs(x - k[0]) < 1e-12 for x in k[:d])
            and all(abs(x - k[-1]) < 1e-12 for x in k[-d:]))


def _nurbs_drop_cv(nc, idx):
    """`nc` (clamped) without control point `idx`. Exact: the remaining CVs and weights are
    the old ones, untouched.

    (B-spline locality): to keep the degree, ONE interior knot goes with the CV --
    the one nearest the removed CV's Greville abscissa, the parameter that CV "owns". So
    only the curve near the removed point changes; the rest of a circle stays exactly the
    old arcs. When the count no longer supports the degree (n - 1 < d + 1), the degree
    drops to n - 2 with a clamped Bezier knot vector over the same domain.
    """
    n, d = len(nc.Points), int(nc.Degree)
    m = n - 1
    if m < 2:
        raise _Refuse("a curve needs at least 2 control points")
    cvs = [nc.Points[i] for i in range(n) if i != idx]
    k = _knots(nc)
    if m >= d + 1:
        g = sum(k[idx:idx + d]) / d                  # Greville abscissa of CV idx
        interior = range(d, n - 1)                   # stored knots between the clamps
        drop = min(interior, key=lambda i: (abs(k[i] - g), i))
        knots = k[:drop] + k[drop + 1:]
        return _build_nurbs(cvs, d, knots)
    nd = m - 1
    return _build_nurbs(cvs, nd, [k[0]] * nd + [k[-1]] * nd)


def _remove_from_nurbs(nc, indices):
    if bool(getattr(nc, "IsPeriodic", False)):
        if nc.IsRational:
            raise _Refuse("removing a point from a RATIONAL periodic curve is not "
                          "implemented yet")
        distinct = control_point_count(nc)
        keep = [control_point_at(nc, i) for i in range(distinct) if i not in indices]
        if len(keep) < 3:
            raise _Refuse("a closed curve needs at least 3 control points")
        return _make_periodic_curve([r3.Point3d(*p) for p in keep], int(nc.Degree))
    if not _clamped(nc):
        raise _Refuse("removing a point from an unclamped, non-periodic curve is not "
                      "implemented yet")
    n = len(nc.Points)
    first, last = control_point_at(nc, 0), control_point_at(nc, n - 1)
    closed = bool(nc.IsClosed) and math.dist(first, last) < 1e-9
    idx = sorted({(0 if (closed and i == n - 1) else i) for i in indices}, reverse=True)
    if closed and n - 1 - len(idx) < 3:
        raise _Refuse("a closed curve needs at least 3 distinct control points")
    out = nc
    for i in idx:
        if closed and i == 0:
            # the SEAM: it moves to the next point, so the curve stays closed
            cnt = len(out.Points)
            k = _knots(out)
            d = int(out.Degree)
            cvs = [out.Points[j] for j in range(1, cnt - 1)] + [out.Points[1]]
            if cnt - 1 >= d + 1:
                knots = k[:d] + k[d + 1:]            # the knot the seam CV owned
                out = _build_nurbs(cvs, d, knots)
            else:
                nd = cnt - 2
                out = _build_nurbs(cvs, nd, [k[0]] * nd + [k[-1]] * nd)
        else:
            out = _nurbs_drop_cv(out, i)
    return out


def _remove_from_polyline(pl, indices):
    verts = [pl.Point(i) for i in range(int(pl.PointCount))]
    closed = len(verts) > 2 and verts[0].DistanceTo(verts[-1]) < 1e-9
    n = len(verts)
    drop = {(0 if (closed and i == n - 1) else i) for i in indices}
    if closed:
        keep = [verts[i] for i in range(n - 1) if i not in drop]
        if len(keep) < 3:
            raise _Refuse("a closed polyline needs at least 3 distinct points")
        return r3.PolylineCurve(keep + [keep[0]])   # a removed seam moves to the next point
    keep = [verts[i] for i in range(n) if i not in drop]
    if len(keep) < 2:
        raise _Refuse("a polyline needs at least 2 points")
    return r3.PolylineCurve(keep)


def _remove_leaf_point(leaf, j):
    """`leaf` without point `j`, or None when the leaf would vanish (a 2-point leaf)."""
    if isinstance(leaf, r3.LineCurve):
        return None
    count = int(leaf.PointCount) if isinstance(leaf, r3.PolylineCurve) else len(leaf.Points)
    if count <= 2:
        return None
    if isinstance(leaf, r3.PolylineCurve):
        return _remove_from_polyline(leaf, [j])
    return _remove_from_nurbs(leaf, [j])


def _leaf_vertices(leaf):
    return [r3.Point3d(*p) for p in _leaf_points(leaf)]


def _without_end(leaf, at_start):
    """A STRAIGHT leaf without its first (or last) vertex, or None if nothing is left."""
    v = _leaf_vertices(leaf)
    v = v[1:] if at_start else v[:-1]
    return r3.PolylineCurve(v) if len(v) >= 2 else None


def _join_without_shared_cv(a, b):
    """MEASURED reference CAD application 8.35 grip Delete: exact SDK concatenation, Rust CV/knot policy.

    Native List evidence: bug145 owned synthetic cubic, mixed-degree, rational arc
    and closed-seam probes, 2026-11-24. Degree elevation is exact native openNURBS;
    the remaining homogeneous CVs/knots are copied, never fitted or sampled.
    """
    from . import native_pure, nurbs_data
    left, right = a.ToNurbsCurve(), b.ToNurbsCurve()
    if left is None or right is None or not (_clamped(left) and _clamped(right)):
        raise _Refuse("curved-joint deletion needs two clamped NURBS segments")
    degree = max(left.Degree, right.Degree)
    if not left.IncreaseDegree(degree) or not right.IncreaseDegree(degree):
        raise _Refuse("the SDK could not exactly elevate this joint's segments")
    pair = r3.PolyCurve()
    if not pair.Append(left) or not pair.Append(right):
        raise _Refuse("the exact segments do not join")
    joined = pair.ToNurbsCurve()
    if joined is None or len(joined.Points) != len(left.Points) + len(right.Points) - 1:
        raise _Refuse("the SDK did not preserve this joint's control-point structure")
    order, _rational, knots, cvs = nurbs_data.arrays(joined)
    result = native_pure.remove_join_cv(order, knots, cvs, len(left.Points)-1)
    if result is None:
        raise _Refuse("native exact curved-joint deletion is unavailable or refused this data")
    knots, cvs = result
    points = [r3.Point4d(*cvs[i:i+4]) for i in range(0, len(cvs), 4)]
    # Actual grip Delete retains homogeneous storage even when all weights are one.
    return _build_nurbs(points, degree, knots, rational=True)


def _remove_from_polycurve_once(pc, index):
    got = _polycurve_grips(pc)
    if got is None:
        raise _Refuse("this joined curve has a segment whose points cannot be edited")
    leaves, grips = got
    leaves = [lf.Duplicate() for lf in leaves]
    owners = grips[index]
    joined_slot = None
    closed = len(owners) == 2 and owners[0] == (0, 0) and owners[1][0] == len(leaves) - 1 \
        and len(leaves) > 1
    if len(owners) == 1 or (len(owners) == 2 and owners[0][0] == owners[1][0]):
        # A one-segment closed PolyCurve has two endpoint handles on ONE leaf,
        # not two neighbours to concatenate. Use its existing NURBS seam policy.
        k, j = owners[0]
        new = _remove_leaf_point(leaves[k], j)
        if new is None:
            if bool(pc.IsClosed):
                raise _Refuse("that point is the only interior point of a straight segment "
                              "of a closed curve")
            leaves.pop(k)                           # an open END segment drops off
        else:
            leaves[k] = new
    else:
        (ka, ja), (kb, jb) = (owners[1], owners[0]) if closed else (owners[0], owners[1])
        a, b = leaves[ka], leaves[kb]
        if not (_straight_leaf(a) and _straight_leaf(b)):
            merged = _join_without_shared_cv(a, b)
            joined_slot = r3.Interval(a.Domain.T0, a.Domain.T1)
            leaves = (leaves[1:-1] + [merged] if closed else
                      leaves[:ka] + [merged] + leaves[kb + 1:])
        else:
            # Straight leaves retain the established polyline-vertex behavior.
            p, q = _leaf_vertices(a)[-2], _leaf_vertices(b)[1]
            a2, b2 = _without_end(a, at_start=False), _without_end(b, at_start=True)
            bridge_seg = r3.LineCurve(p, q)
            if closed:
                leaves = ([b2] if b2 else []) + leaves[1:-1] + ([a2] if a2 else []) + [bridge_seg]
            else:
                leaves = (leaves[:ka] + ([a2] if a2 else []) + [bridge_seg]
                          + ([b2] if b2 else []) + leaves[kb + 1:])
    if not leaves:
        raise _Refuse("nothing would be left of the curve")
    if len(leaves) == 1 and joined_slot is None:
        return leaves[0]
    out = r3.PolyCurve()
    for lf in leaves:
        # Append matches neighbouring endpoints; AppendSegment preserves untouched
        # native leaves byte-for-byte, including tiny existing trim/domain values.
        append = out.AppendSegment if joined_slot is not None else out.Append
        if not append(lf):
            raise _Refuse("the segments no longer join after that removal")
    if len(leaves) == 1 and joined_slot is not None:
        out.Domain = joined_slot  # native one-segment PolyCurve retains the former slot
    return out


def remove_control_points(geom, indices):
    """Return `geom` without the control points `indices`.

    Returns ``(new_curve, message)``. The caller swaps the NEW curve in
    (`model.replace_geometry`); `geom` itself is never changed. Or it returns
    ``(None, reason)``, leaving the curve unchanged and returning the refusal reason.

    `indices` are grip indices exactly as `control_points(geom)` numbers them:
    * a closed clamped curve's seam appears there as index 0 AND n-1; both mean the seam;
    * a periodic curve's wrapped copies are not counted;
    * a PolyCurve's joints are counted once.

    (the command behavior): "removes control points
    from a curve... Removing control points affects the shape of the curve". The success
    message is the command UI's "Deleted 1 control point." / "Deleted %d control points."

    * NurbsCurve: the CVs and their weights go, and every other CV is kept EXACTLY. It is
      a new exact NURBS, never a refit (`_nurbs_drop_cv` documents the knot choice).
      * A closed clamped curve stays closed: removing the seam moves it to the next CV.
      * A periodic curve stays periodic: it is rebuilt from its remaining distinct points
        (uniform knots, ).
      * A degree-1 NURBS (our `make_line`, `make_polyline(degree=1)`) loses exactly its
        vertices.
    * PolylineCurve: the vertices go, and a closed one stays closed.
    * LineCurve or any 2-point curve: refused. there is no evidence that the reference CAD application
      turns a curve into a point, and a line has only its ends.
    * PolyCurve: only the segment that owns the point changes. A 2-point segment at an
      open END drops off. A JOINT between two STRAIGHT segments goes, and a straight
      segment bridges the gap (polyline behaviour). A curved joint exactly elevates and
      concatenates its neighbours, then Rust deletes the shared CV and one join knot.
      Closed seam removal rotates to the next segment and stays closed. Batch edits
      containing a curved joint are refused until their mixed-degree mapping is qualified.

    Refused, by name: too few points (an open curve needs 2, a closed one 3 distinct), an
    index out of range, no indices, and any non-curve.
    """
    try:
        idx = sorted({int(i) for i in indices})
    except (TypeError, ValueError):
        return None, "control point indices must be whole numbers"
    if not idx:
        return None, "no control points were selected"
    if not isinstance(geom, r3.Curve):
        return None, f"a {type(geom).__name__} has no curve control points to remove"
    count = control_point_count(geom)
    bad = [i for i in idx if i < 0 or i >= count]
    if bad:
        return None, (f"control point {bad[0]} does not exist (this curve has {count}, "
                      f"numbered 0..{count - 1})")
    if isinstance(geom, r3.PolyCurve) and len(idx) > 1:
        table = _polycurve_grips(geom)
        if table is not None:
            leaves, grips = table
            if any(len(grips[i]) == 2 and any(not _straight_leaf(leaves[k]) for k, _j in grips[i])
                   for i in idx):
                return None, "delete curved joints one at a time; mixed-degree batch grip mapping is not qualified"
    try:
        if isinstance(geom, r3.LineCurve):
            raise _Refuse("a line has only its two end points -- removing one would leave "
                          "no curve")
        if isinstance(geom, r3.PolylineCurve):
            out = _remove_from_polyline(geom, idx)
        elif isinstance(geom, r3.NurbsCurve):
            out = _remove_from_nurbs(geom.Duplicate(), idx)
        elif isinstance(geom, r3.PolyCurve):
            out = geom.Duplicate()
            for i in reversed(idx):                  # highest first: lower grips keep
                if not isinstance(out, r3.PolyCurve):  # their numbers
                    out, msg = remove_control_points(out, [i])
                    if out is None:
                        raise _Refuse(msg)
                    continue
                out = _remove_from_polycurve_once(out, i)
        else:
            raise _Refuse(f"removing control points from a {type(geom).__name__} is not "
                          f"implemented yet")
    except _Refuse as e:
        return None, str(e)
    n = len(idx)
    return out, ("Deleted 1 control point." if n == 1 else f"Deleted {n} control points.")


# ---------------------------------------------------------------------------
# surface control-point grid, with seam-preserving edits
# ---------------------------------------------------------------------------

def surface_control_points(surface):
    """The 2-D grid of a NurbsSurface's control points, `grid[iu][iv]` in world
    coordinates (weights divided out). Dimensions are `Points.CountU` by
    `Points.CountV`. [] for anything without a surface control-point list.

    handled a closed CURVE's seam; `control_points` reads curves only, and
    `ui._control_point_locations` said a surface's grid "is a different traversal
    and is NOT guessed at here". This is that traversal.
    """
    pts = getattr(surface, "Points", None)
    if pts is None or not hasattr(pts, "CountU"):
        return []
    grid = []
    for i in range(pts.CountU):
        row = []
        for j in range(pts.CountV):
            cp = pts.GetControlPoint(i, j)
            w = getattr(cp, "W", 1.0) or 1.0
            row.append((cp.X / w, cp.Y / w, cp.Z / w))
        grid.append(row)
    return grid


def set_surface_control_point(surface, iu, iv, location):
    """Move surface control point (iu, iv) to world `location`, preserving SEAM
    closure (- the surface half of ). True on success.

    A NurbsSurface closed in U has its first and last control-point COLUMNS
    coincident (the seam); closed in V, its first and last ROWS. Moving a seam
    control point must move its twin(s), or the surface tears open along the
    seam. It fires only when the twin is CURRENTLY coincident (an open surface is
    untouched), and NEVER at a singular POLE (`IsAtSingularity`) -- a pole is a
    whole edge collapsed to a point, not a seam, and pairing only two of its
    coincident points would tear it. A torus (closed in both directions) moves
    the diagonal corner twin as well. Display-layer wiring is handled separately.
    """
    pts = getattr(surface, "Points", None)
    if pts is None or not hasattr(pts, "CountU"):
        return False
    if not (0 <= iu < pts.CountU and 0 <= iv < pts.CountV):
        return False
    x, y, z = (float(c) for c in location)
    try:
        for (i, j) in _surface_seam_twins(surface, iu, iv):
            w = getattr(pts.GetControlPoint(i, j), "W", 1.0) or 1.0
            pts[i, j] = r3.Point4d(x * w, y * w, z * w, w)
    except Exception:  # noqa: BLE001
        return False
    return True


def _surface_seam_twins(surface, iu, iv):
    """The set of (i, j) indices to move together with (iu, iv) to keep a closed
    surface closed. Always includes (iu, iv) itself; empty of twins for an open
    surface, an interior point, or a singular pole."""
    pts = surface.Points
    nu, nv = pts.CountU, pts.CountV
    targets = {(iu, iv)}

    def coincident(a, b):
        ca, cb = pts.GetControlPoint(*a), pts.GetControlPoint(*b)
        wa = getattr(ca, "W", 1.0) or 1.0
        wb = getattr(cb, "W", 1.0) or 1.0
        return math.dist((ca.X / wa, ca.Y / wa, ca.Z / wa),
                         (cb.X / wb, cb.Y / wb, cb.Z / wb)) < 1e-9

    closed_u = _srf_closed(surface, 0)
    closed_v = _srf_closed(surface, 1)
    # A pole ROW (a singular V-end) makes column 0 and last coincide for reasons
    # that are NOT the U-seam; a pole COLUMN likewise for the V-seam. Skip those.
    on_pole_row = iv in (0, nv - 1) and _edge_is_singular(surface, "v", iv)
    on_pole_col = iu in (0, nu - 1) and _edge_is_singular(surface, "u", iu)

    if closed_u and iu in (0, nu - 1) and not on_pole_row:
        other = nu - 1 if iu == 0 else 0
        if coincident((iu, iv), (other, iv)):
            targets.add((other, iv))
    if closed_v and iv in (0, nv - 1) and not on_pole_col:
        other = nv - 1 if iv == 0 else 0
        if coincident((iu, iv), (iu, other)):
            targets.add((iu, other))
    if (closed_u and closed_v and iu in (0, nu - 1) and iv in (0, nv - 1)
            and not on_pole_row and not on_pole_col):
        ou = nu - 1 if iu == 0 else 0
        ov = nv - 1 if iv == 0 else 0
        if coincident((iu, iv), (ou, ov)):
            targets.add((ou, ov))
    return targets


def _srf_closed(surface, direction):
    try:
        return bool(surface.IsClosed(direction))
    except Exception:  # noqa: BLE001
        return False


def _edge_is_singular(surface, which, index):
    """Is the U- or V-domain end at `index` a singular pole (a collapsed edge)?

    `IsAtSingularity(u, v, exact)` is the documented way to tell, so the
    pole is identified from the surface, not from coordinates.
    """
    try:
        du, dv = surface.Domain(0), surface.Domain(1)
        if which == "v":
            v = dv.T0 if index == 0 else dv.T1
            return bool(surface.IsAtSingularity(du.T0, v, True))
        u = du.T0 if index == 0 else du.T1
        return bool(surface.IsAtSingularity(u, dv.T0, True))
    except Exception:  # noqa: BLE001
        return False


def transform_point(xform, point):
    """Apply a rhino3dm `Transform` to a world ``(x, y, z)``. Returns a tuple.

    Needed because the Gumball's transforms are built for whole objects, but when
    control points are selected they have to be applied to each GRIP's location
    instead. Doing it by hand keeps every Gumball mode -- move, rotate, and the
    three scales -- working on control points without a special case per mode.

    `Transform` is row-major with the translation in column 3, the same convention
    `_apply_transform_to_selection` relies on, so the rows multiply through
    directly. The homogeneous w is divided out when it is not 1, which a
    perspective-like transform would produce; the reference CAD application's gumball never makes one, but
    silently ignoring it would be a latent bug.
    """
    try:
        x, y, z = (float(c) for c in point)
        nx = xform.M00 * x + xform.M01 * y + xform.M02 * z + xform.M03
        ny = xform.M10 * x + xform.M11 * y + xform.M12 * z + xform.M13
        nz = xform.M20 * x + xform.M21 * y + xform.M22 * z + xform.M23
        w = xform.M30 * x + xform.M31 * y + xform.M32 * z + xform.M33
    except Exception:  # noqa: BLE001
        return None
    if w and abs(w - 1.0) > 1e-12:
        return (nx / w, ny / w, nz / w)
    return (nx, ny, nz)


# ---------------------------------------------------------------------------
# Join (the command behavior)
#
#     "The Join command connects objects together to form a single object. Join
#     turns lines into polylines, curves into polycurves"... "You can join
#     curves that touch end-to-end."
#
# The ORDERING and REVERSAL decisions are pure arithmetic and live in
# `joinchain.py`, which also records why rhino3dm cannot be trusted to make them
# (`PolyCurve.Append` neither checks the gap nor reverses a backwards
# curve, and reports `HasGap == False` in both cases). This half owns only the
# kernel calls.
# ---------------------------------------------------------------------------

def curve_ends(geom):
    """``(start, end)`` world tuples of a curve, or None when `geom` is not one."""
    if not isinstance(geom, r3.Curve):
        return None
    try:
        return _xyz(geom.PointAtStart), _xyz(geom.PointAtEnd)
    except Exception:  # noqa: BLE001
        return None


def _polyline_vertices(geom):
    """`geom`'s vertices in order when it is made only of straight runs, else None.

    This is what decides polyline-vs-polycurve, which is the reference CAD application's own distinction:
    *"Join turns lines into polylines, curves into polycurves"*.

    The test is `Curve.IsPolyline` rather than the concrete class, because our
    own `make_line` stores a line as a **NurbsCurve**
    (``LineCurve(...).ToNurbsCurve``) -- so an `isinstance` check made joining
    two of our own `Line`s produce a PolyCurve, which the help says it should not.
    a NurbsCurve built from a line reports ``IsLinear == True`` and
    ``IsPolyline == True``; one built from a polyline reports ``IsPolyline ==
    True`` and ``IsLinear == False``; one built from an arc reports **False**
    for both. So `IsPolyline` is exactly the "only straight runs" question,
    whatever the class -- and `IsLinear` would be wrong, since it is False for a
    bent polyline.

    An arc, a free NURBS curve or a mixed PolyCurve therefore returns None and
    goes down the PolyCurve route rather than being flattened into line segments,
    which would silently destroy curvature.
    """
    if isinstance(geom, r3.PolylineCurve):
        try:
            return [_xyz(geom.Point(i)) for i in range(int(geom.PointCount))]
        except Exception:  # noqa: BLE001
            return None
    try:
        if not geom.IsPolyline():
            return None
        pline = geom.TryGetPolyline()
    except Exception:  # noqa: BLE001
        return None
    if pline is None:
        return None
    try:
        return [_xyz(p) for p in pline]
    except Exception:  # noqa: BLE001
        return None


def _build_polyline_chain(members, geoms, tolerance):
    """A PolylineCurve for a chain of straight runs, or None if any isn't straight."""
    verts = []
    for key, reverse in members:
        run = _polyline_vertices(geoms[key])
        if run is None:
            return None
        if reverse:
            run = list(reversed(run))
        if verts and math.dist(verts[-1], run[0]) <= tolerance:
            run = run[1:]          # the shared joint is one vertex, not two
        verts.extend(run)
    if len(verts) < 2:
        return None
    return r3.PolylineCurve([r3.Point3d(*v) for v in verts])


def _build_polycurve_chain(members, geoms, tolerance=None):
    """A PolyCurve for a chain, reversing the members that need it.

    Every member is `Duplicate`d first: `Reverse` mutates in place,
    and the originals still belong to the document until the command decides the
    join succeeded.

    MEASURED (Research13 #78): joining two end-to-end lines and a free curve gave
    the reference CAD application's "Open polycurve with 2 curve segments" -- segment 1 an open POLYLINE
    with 3 points (the two lines merged), segment 2 the NURBS curve. So a run of
    two or more consecutive straight members becomes ONE polyline segment here,
    built by the same vertex merge as `_build_polyline_chain`.

    `RemoveNesting` is called at the end because appending a PolyCurve into a
    PolyCurve NESTS it -- two curves of 1 and 2 segments append to
    `SegmentCount == 2` with `IsNested == True`, and flatten to 3 afterwards.
    """
    out = r3.PolyCurve()
    run = []

    def flush():
        if not run:
            return True
        if len(run) >= 2 and tolerance is not None:
            piece = _build_polyline_chain(list(run), geoms, tolerance)
            if piece is not None:
                run.clear()
                return out.Append(piece)
        for key, reverse in run:
            piece = geoms[key].Duplicate()
            if reverse and not piece.Reverse():
                return False
            if not out.Append(piece):
                return False
        run.clear()
        return True

    for key, reverse in members:
        if _polyline_vertices(geoms[key]) is not None:
            run.append((key, reverse))
            continue
        if not flush():
            return None
        piece = geoms[key].Duplicate()
        if reverse and not piece.Reverse():
            return None
        if not out.Append(piece):
            return None
    if not flush():
        return None
    if out.IsNested:
        out.RemoveNesting()
    return out


def join_breps(items, tolerance):
    """Exact Join candidate: [(name, Brep)] -> [(names, new Brep, closed)].

    Only native connected groups consuming at least two distinct inputs are
    returned. Singletons/solids are omitted and caller inputs are never modified.
    Names in each group retain selection order. ``tolerance`` is the already
    qualified sewing distance; the command's 2x-document policy is NOT repeated.
    Raise KernelError by name on unsupported input/capability/geometry or missing
    exact document writer. No mesh/proxy or Python sewing fallback is permitted.
    Python is unavoidable rhino3dm/OCP handle and persistence glue only.
    """
    from copy import deepcopy
    k, occt, native = _kernel(), _occt(), _native_geometry()
    if occt is None or native is None or not native.join_exact_available():
        raise k.KernelError("native exact Join mapped/verification capability unavailable")
    items = list(items)
    if not 2 <= len(items) <= 256:
        raise k.KernelError("exact Join requires two to 256 surface/polysurface inputs")
    names, shapes, recipes = [], [], []
    for name, geom in items:
        if name in names:
            raise k.KernelError(f"exact Join duplicate input name: {name!r}")
        if not isinstance(geom, r3.Brep) or not geom.IsValid:
            raise k.KernelError(f"exact Join {name!r}: expected a valid Brep")
        if k.representation_of(geom) == k.MESH_DERIVED:
            raise k.KernelError(f"exact Join {name!r}: faceted/mesh-derived input is unsupported")
        # Convert a private SDK copy when a plain exact Brep has no recipe. Never
        # attach recipes/tags to caller inputs merely to attempt a join.
        operand = geom.Duplicate()
        shape, recipe = _occt_operand(geom), k.recipe_of(geom)
        if shape is not None and recipe is None:
            recipe = occt.native_master_recipe(shape)
        if shape is None or recipe is None:
            if k.representation_of(geom) == k.ANALYTIC_MASTER:
                raise k.KernelError(f"exact Join {name!r}: analytic master/recipe is unavailable")
            if not record_exact_recipe(operand, tolerance=tolerance):
                raise k.KernelError(f"exact Join {name!r}: no exact rebuildable operand: {last_occt_decline()}")
            shape, recipe = k.master_of(operand), k.recipe_of(operand)
        # Keep nested construction history; native replay below refuses a stale
        # operand recipe instead of silently binding the wrong geometry.
        names.append(name)
        shapes.append(shape)
        recipes.append(deepcopy(recipe))
    outcome, mapping = native.join_exact(occt.join_pack(shapes), tolerance)
    if not outcome.ok:
        raise k.KernelError(outcome.detail)
    groups = occt.join_unpack(outcome.data)
    if len(groups) != len(mapping):
        raise k.KernelError("exact Join group/provenance count mismatch")
    results = []
    for shape, (indices, closed) in zip(groups, mapping):
        if len(indices) < 2:
            continue
        # Rebuild this natively traced subset in isolation: unrelated groups can
        # change OCCT traversal/serialization order, which must not become part of
        # a group's persistent binding. Membership is never rediscovered spatially.
        isolated, isolated_map = native.join_exact(occt.join_pack([shapes[i] for i in indices]), tolerance)
        if (not isolated.ok or len(isolated_map) != 1
                or isolated_map[0] != (tuple(range(len(indices))), closed)):
            raise k.KernelError("exact Join group isolation/provenance failed: " + isolated.detail)
        isolated_groups = occt.join_unpack(isolated.data)
        if len(isolated_groups) != 1:
            raise k.KernelError("exact Join isolated result count mismatch")
        shape = isolated_groups[0]
        recipe = {"kind": "join_exact", "version": 1,
                  "operands": [recipes[i] for i in indices],
                  "tolerance": tolerance, "result": occt.native_master_recipe(shape)}
        # Binding is native and exact, not a nearest group index or sampled test.
        occt.from_recipe(recipe)
        brep = _onbrep().exact_brep(shape, occt)
        if brep is None or not brep.IsValid or brep.IsSolid != closed:
            raise k.KernelError("exact Join exact document conversion failed: "
                                f"{_onbrep().last_error()}; no faceted fallback")
        if (not brep.SetUserString(k.DOCUMENT_FORM_KEY, "exact")
                or not k.record_recipe(brep, recipe)):
            raise k.KernelError("exact Join could not persist its recipe tree")
        k.register_master(brep, shape)
        results.append(([names[i] for i in indices], brep, closed))
    return results


def join_curves(items, tolerance):
    """Join what can be joined among `items`.

    `items` is ``[(key, curve_geometry)]`` in **selection order** -- the help makes
    that order significant (*"The order the objects are selected determines the
    layer of the new joined object"*), so it is preserved rather than sorted.

    Returns ``[(keys, geometry, closed)]``, one entry per chain of **two or more**
    curves that touch end-to-end within `tolerance`. A curve that joins to nothing
    produces no entry at all, so the caller never deletes and re-adds an object
    for a join that did not happen.
    """
    from . import joinchain

    segs = []
    geoms = {}
    for key, geom in items:
        ends = curve_ends(geom)
        if ends is None:
            continue           # not a curve; surfaces/meshes are a separate job
        segs.append((key, ends[0], ends[1]))
        geoms[key] = geom

    out = []
    for chain in joinchain.joinable(segs, tolerance):
        geom = _build_polyline_chain(chain.members, geoms, tolerance)
        if geom is None:
            geom = _build_polycurve_chain(chain.members, geoms, tolerance)
        if geom is not None:
            out.append((chain.keys, geom, chain.closed))
    return out


def explode_curve(geom):
    """`Explode`'s pieces for a curve, or None when it has nothing to explode.

    (the command behavior) -- Explode's own results table:

        Polycurve -> "Single segment curves."
        Polyline  -> "Single segment lines/curves."

    Returns a list of NEW curves; the input is never mutated. None (not an empty
    list) means "this curve is already a single segment", which is a different
    answer from "it exploded into nothing" and lets the caller say so honestly.

    Two shapes, both * `PolyCurve.Explode` exists and returns a tuple of its segment curves.
    * `PolylineCurve` has **no** `Explode` (AttributeError), and neither does
      `NurbsCurve`. A polyline of any flavour is therefore taken apart through
      `_polyline_vertices`, which is the same `IsPolyline`/`TryGetPolyline`
      route `Join` uses -- so `Explode` undoes exactly what `Join` produced.
    """
    if isinstance(geom, r3.PolyCurve):
        try:
            parts = list(geom.Explode() or ())
        except Exception:  # noqa: BLE001
            return None
        return parts or None
    verts = _polyline_vertices(geom)
    if verts is None and isinstance(geom, r3.NurbsCurve):
        return _explode_nurbs_at_kinks(geom)
    if verts is None or len(verts) < 3:
        return None          # a single line/arc/circle is already one segment
    return [r3.LineCurve(r3.Point3d(*a), r3.Point3d(*b))
            for a, b in zip(verts, verts[1:])
            if math.dist(a, b) > 0.0]


def _explode_nurbs_at_kinks(geom):
    """One NURBS curve split at its kinks (#155), or None when it has none.

    DERIVED: a kink is "a point where a curve dramatically changes direction" and
    InsertKink leaves "multiple joined curves", so Explode separates them. The kink
    parameters come from Rust (`nurbs_data.kink_parameters`); every piece is
    openNURBS's exact `Trim` at a full-multiplicity knot, so no geometry is refit.
    """
    from . import nurbs_data
    params = nurbs_data.kink_parameters(geom)
    if not params:
        return None
    dom = geom.Domain
    cuts = [dom.T0, *params, dom.T1]
    pieces = []
    for t0, t1 in zip(cuts, cuts[1:]):
        piece = geom.Trim(t0, t1)
        if piece is None:
            return None      # refuse whole rather than drop a piece
        pieces.append(piece)
    return pieces


def curve_segments(geom, samples=16):
    """One entry per SUB-OBJECT segment of `geom`, for sub-object selection.

    Returns ``[(index, points, grips)]``:

    * `index` is the segment's position along the curve, which is what the user
      sees and what `Explode` would produce in the same order.
    * `points` is a world-space sample of just that segment, dense enough to
      hit-test against the pixels it draws.
    * `grips` is the tuple of CONTROL-POINT indices that segment is made of, or
      ```` when they cannot be worked out. A Gumball can only move a segment by
      moving its grips, so an empty tuple is the honest way to say "selectable,
      but not movable" rather than moving the wrong thing.

    Returns ``[]`` for a curve with nothing to sub-select -- a single line, arc or
    circle IS one segment, and offering to sub-select the whole of an object is
    not sub-object selection.

    Grips are known only for the polyline shapes, where vertex *i* of the curve is
    control point *i* and segment *i* spans ``(i, i+1)`` -- which is exactly the
    representation `_polyline_vertices` returns. A `PolyCurve` has no `.Points` at
    all (neither `Points` nor `PointCount`), so its segments come back
    with no grips.
    """
    verts = _polyline_vertices(geom)
    if verts is not None:
        if len(verts) < 3:
            return []
        # The grip mapping holds only when there really is one control point per
        # vertex. That is true of a PolylineCurve and of a degree-1 NurbsCurve, but
        # `_polyline_vertices` also answers for curves reached through
        # `TryGetPolyline`, so it is CHECKED rather than assumed -- a wrong grip
        # index would move a different part of the curve.
        aligned = control_point_count(geom) == len(verts)
        return [(i, [a, b], (i, i + 1) if aligned else ())
                for i, (a, b) in enumerate(zip(verts, verts[1:]))]
    if isinstance(geom, r3.PolyCurve):
        out = []
        try:
            count = int(geom.SegmentCount)
        except Exception:  # noqa: BLE001
            return []
        if count < 2:
            return []
        for i in range(count):
            try:
                seg = geom.SegmentCurve(i)
            except Exception:  # noqa: BLE001
                continue
            out.append((i, sample_curve_xyz(seg, samples), ()))
        return out
    return []


def snap_targets(model, samples=SNAP_SAMPLES):
    """Every snappable target in a `NarwhalModel`.

    Walks the File3dm object table, so it sees exactly the geometry the document
    holds -- not the Blender meshes, which are only a tessellation of it.
    """
    out = []
    file3dm = getattr(model, "file", None)
    if file3dm is None:
        return out
    for fobj in file3dm.Objects:
        name = ""
        try:
            name = fobj.Attributes.Name or ""
        except Exception:  # noqa: BLE001
            pass
        out.extend(geometry_snap_targets(fobj.Geometry, name=name,
                                        samples=samples))
    return out


def _bbox_corners(geom):
    """``(lo, hi)`` of rhino3dm's `GetBoundingBox`, or None.

    For a curve that box contains the whole curve (a NURBS curve lies inside the hull
    of its control points, and openNURBS boxes at least that hull), so it contains
    every sample, vertex and exact `Near` point taken from it.
    """
    bb = geom.GetBoundingBox()
    if bb is None or not bb.IsValid:
        return None
    lo, hi = bb.Min, bb.Max
    return (lo.X, lo.Y, lo.Z), (hi.X, hi.Y, hi.Z)


def _curve_extent(curve):
    """The box holding every snap `curve_snap_target(curve)` can offer, or None.

    The curve's own box, PLUS its analytic centre: an arc's (or elliptical arc's)
    centre lies OUTSIDE the arc, and `Cen` snaps to it. `_curve_center` is called
    with no corners, so it answers exactly the analytic half of what the target gets
    (a closed polyline's corner average lies inside the box anyway).
    """
    box = _bbox_corners(curve)
    if box is None:
        return None
    lo, hi = list(box[0]), list(box[1])
    c = _curve_center(curve, (), False)
    if c is not None:
        for k in range(3):
            lo[k] = min(lo[k], c[k])
            hi[k] = max(hi[k], c[k])
    return tuple(lo), tuple(hi)


def _safe_extent(fn, geom):
    """`fn(geom)`, or None (= "never cull") if it raises."""
    try:
        return fn(geom)
    except Exception:  # noqa: BLE001
        return None


def _point_extent(geom):
    p = _xyz(geom.Location)
    return p, p


def object_snap_sources(geom):
    """`geometry_snap_targets(geom)` split into its independent SOURCES, cheaply:
    ``[(source, is_edge, extent)]``.

    `snap_source_targets(source, is_edge, name)` turns one source into its targets, and
    concatenating that over the list, in order, gives exactly `geometry_snap_targets`
    -- the same dispatch (point, then Brep edges one by one, then curve). A Brep is one
    source per edge because one solid can have thousands of edges, and eagerly sampling
    all of them is expensive.

    `extent` is a world box ``(lo, hi)`` holding EVERY snap point that source can
    produce, or None when no box can be stated -- callers must read None as "never
    cull this". Anything that raises gives None rather than a box that might be too
    small: an over-kept source costs time, an under-kept one silently loses a snap.
    """
    if geom is None:
        return []
    location = getattr(geom, "Location", None)
    if location is not None and hasattr(location, "X"):
        return [(geom, False, _safe_extent(_point_extent, geom))]
    # The live UI uses this lazy index rather than geometry_snap_targets directly.
    # Its extents AND targets must come from the same authoritative edge curves.
    if _kernel().master_of(geom) is not None:
        return [(curve, True, _safe_extent(_curve_extent, curve))
                for curve in _analytic_snap_curves(geom)]
    if isinstance(geom, r3.Extrusion):
        geom = geom.ToBrep(True)
    edges = getattr(geom, "Edges", None)
    if edges is not None:
        try:
            count = len(edges)
        except Exception:  # noqa: BLE001
            count = 0
        out = []
        record = _native_nearest().BrepRecord(geom)
        for i in range(count):
            try:
                edge = edges[i]
            except Exception:  # noqa: BLE001
                continue       # `geometry_snap_targets` skips it too
            out.append((_EdgeSource(edge, record), True, _safe_extent(_curve_extent, edge)))
        return out
    if hasattr(geom, "Domain") and hasattr(geom, "PointAt"):
        return [(geom, False, _safe_extent(_curve_extent, geom))]
    return []


class _EdgeSource:
    """One Brep edge as an `object_snap_sources` source: the edge and its Brep's shared
    `native_nearest.BrepRecord`, which its samples read."""
    __slots__ = ("edge", "brep")

    def __init__(self, edge, brep):
        self.edge, self.brep = edge, brep


def snap_source_targets(source, is_edge, name="", samples=SNAP_SAMPLES):
    """The `osnap.SnapTarget`s of one `object_snap_sources` entry."""
    if not is_edge:
        return geometry_snap_targets(source, name=name, samples=samples)
    curve, brep = ((source.edge, source.brep) if isinstance(source, _EdgeSource)
                   else (source, None))
    try:
        target = curve_snap_target(curve, name=name, samples=samples, brep=brep)
    except Exception:  # noqa: BLE001
        target = None
    return [target] if target is not None else []


