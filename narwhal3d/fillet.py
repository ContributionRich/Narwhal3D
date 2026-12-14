"""Fillet and Chamfer between two curves (pure: rhino3dm SDK glue + required Rust solver).

All corner computation (line/line fillet & chamfer, closed-form primitive offset loci &
intersections, general NURBS Newton refinement, general NURBS arc-length chamfer walk-back,
and joined-curve pick/corner selection) runs in Rust via `narwhal3d.native_fillet`
(`native/pure_core/src/curve_fillet.rs`). Missing native library raises
`NativeFilletError` with no Python fallback.

Python keeps only `rhino3dm` SDK reads (`_primitive`, `_nurbs_pack`), exact SDK curve
construction (`Arc` -> degree-2 rational `NurbsCurve`, `LineCurve`), and SDK trimming
(`_trim_input`, `_trim_at_point`), plus minimal compatibility shims used by
`narwhal3d/tangent_circle.py` until #302 lands.
"""
import math

import rhino3dm as r3


class CornerResult:
    __slots__ = ("curve", "trimmed_a", "trimmed_b")

    def __init__(self, curve, trimmed_a, trimmed_b):
        self.curve = curve            # the fillet arc / the chamfer segment
        self.trimmed_a = trimmed_a    # input a, shortened to the tangent point if trim
        self.trimmed_b = trimmed_b

    def __repr__(self):
        return f"CornerResult({type(self.curve).__name__}, trimmed a/b)"


def _native():
    try:
        from . import native_fillet
    except ImportError:                       # direct file-path loading
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import native_fillet
    return native_fillet


def _nurbs_data():
    try:
        from . import nurbs_data
    except ImportError:
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import nurbs_data
    return nurbs_data


def _nearest():
    try:
        from . import nearest
    except ImportError:
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import nearest
    return nearest


def _intersect():
    try:
        from . import intersect
    except ImportError:
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import intersect
    return intersect


def _nurbs_pack(curve):
    """Extract `(order, knots, cvs, rational, closed)` for read-only Rust evaluation."""
    nurbs = curve if isinstance(curve, r3.NurbsCurve) else curve.ToNurbsCurve()
    if nurbs is None:
        raise ValueError(f"unsupported curve type for fillet/chamfer: {type(curve).__name__}")
    order, rational, knots, cvs = _nurbs_data().arrays(nurbs)
    return order, knots, cvs, bool(rational), bool(curve.IsClosed)


def fillet_lines(line_a, line_b, radius, trim=True):
    """Fillet arc of `radius` in the corner between two LINES."""
    if not _is_linear(line_a) or not _is_linear(line_b):
        raise ValueError("fillet/chamfer implemented for LINES only; a non-linear "
                         "input needs the general iterative case, not built yet")
    a0, a1 = _pt(line_a.PointAtStart), _pt(line_a.PointAtEnd)
    b0, b1 = _pt(line_b.PointAtStart), _pt(line_b.PointAtEnd)
    sol = _native().fillet_lines(a0, a1, b0, b1, radius)
    arc = r3.NurbsCurve.CreateFromArc(
        r3.Arc(r3.Point3d(*sol.t1), r3.Point3d(*sol.mid), r3.Point3d(*sol.t2)))
    ta = r3.LineCurve(r3.Point3d(*sol.far_a), r3.Point3d(*sol.t1)) if trim else line_a
    tb = r3.LineCurve(r3.Point3d(*sol.far_b), r3.Point3d(*sol.t2)) if trim else line_b
    return CornerResult(arc, ta, tb)


def chamfer_lines(line_a, line_b, dist_a, dist_b, trim=True):
    """Straight chamfer cutting `dist_a`/`dist_b` back from the corner between two LINES."""
    if not _is_linear(line_a) or not _is_linear(line_b):
        raise ValueError("fillet/chamfer implemented for LINES only; a non-linear "
                         "input needs the general iterative case, not built yet")
    a0, a1 = _pt(line_a.PointAtStart), _pt(line_a.PointAtEnd)
    b0, b1 = _pt(line_b.PointAtStart), _pt(line_b.PointAtEnd)
    sol = _native().chamfer_lines(a0, a1, b0, b1, dist_a, dist_b)
    seg = r3.LineCurve(r3.Point3d(*sol.t1), r3.Point3d(*sol.t2))
    ta = r3.LineCurve(r3.Point3d(*sol.far_a), r3.Point3d(*sol.t1)) if trim else line_a
    tb = r3.LineCurve(r3.Point3d(*sol.far_b), r3.Point3d(*sol.t2)) if trim else line_b
    return CornerResult(seg, ta, tb)


_EXTEND_OTHER_CHOICES = ("Line", "Smooth")


def _normalise_extend_other(extend_other):
    key = str(extend_other).strip().lower()
    for choice in _EXTEND_OTHER_CHOICES:
        if choice.lower() == key:
            return choice
    raise ValueError(f"unknown ExtendOtherCurvesBy={extend_other!r}; valid: Line, Smooth")


def _cubic_bezier_nurbs(cvs4):
    """Build an exact clamped cubic NURBS curve from 4 Rust-computed Bezier control points."""
    crv = r3.NurbsCurve(3, False, 4, 4)
    for i, p in enumerate(cvs4):
        crv.Points[i] = r3.Point4d(p[0], p[1], p[2], 1.0)
    for i in range(6):
        crv.Knots[i] = 0.0 if i < 3 else 1.0
    return crv


def _join_extension(curve, ext_curve, prepend):
    """Join a Rust-computed smooth extension segment to `curve` as a `PolyCurve`."""
    pc = r3.PolyCurve()
    first, second = (ext_curve, curve) if prepend else (curve, ext_curve)
    if not pc.Append(first) or not pc.Append(second):
        raise ValueError("could not join smooth extension to curve")
    remove = getattr(pc, "RemoveNesting", None)
    if callable(remove):
        remove()
    return pc


def _apply_smooth_trim(curve, ext, foot3, other_foot3, near):
    if ext is not None and ext.cvs is not None:
        return _join_extension(curve, _cubic_bezier_nurbs(ext.cvs), ext.at_start)
    if ext is not None and ext.cvs is None:
        # Chamfer walked past the extension onto the original curve: keep the end
        # opposite the extended end (`at_start` extended Start -> keep End side).
        return _trim_at_point_keep_end(curve, foot3, not ext.at_start, near)
    return _trim_at_point(curve, foot3, other_foot3, near)


def _trim_at_point_keep_end(curve, foot3, keep_start, near):
    res = near.closest_point_on_curve(curve, foot3)
    try:
        split = curve.Split(res.t)
    except Exception:  # noqa: BLE001
        split = None
    if not split or len(split) < 2 or split[0] is None or split[1] is None:
        return curve
    target = _pt(curve.PointAtStart if keep_start else curve.PointAtEnd)

    def dist_to_kept_end(piece):
        s, e = _pt(piece.PointAtStart), _pt(piece.PointAtEnd)
        return min(math.dist(s, target), math.dist(e, target))

    return min(split[:2], key=dist_to_kept_end)


def chamfer_curves(curve_a, curve_b, dist_a, dist_b, trim=True, extend_other="Line", extend_arcs_by="Arc"):
    """Straight chamfer between two curves of any kind."""
    if dist_a < 0 or dist_b < 0:
        raise ValueError("chamfer distances must be non-negative")
    ext_mode = _normalise_extend_other(extend_other)
    pa = _primitive(curve_a)
    pb = _primitive(curve_b)
    if pa is not None and pb is not None and pa[0] == "line" and pb[0] == "line":
        return chamfer_lines(curve_a, curve_b, dist_a, dist_b, trim)
    if (extend_arcs_by == "Line" and pa is not None and pb is not None
            and (pa[0] == "arc" or pb[0] == "arc")):
        hits = [h for h in _intersect().curve_curve(curve_a, curve_b, 1e-6) if not h.overlap]
        if not hits:
            sol = _native().chamfer_primitives_ext(pa, pb, dist_a, dist_b, 1e-6, extend_arcs_by)
            seg = r3.LineCurve(r3.Point3d(*sol.pa3), r3.Point3d(*sol.pb3))
            ta = _trim_or_extend_input(curve_a, pa, sol.pa3, sol.ext_mode_a, sol.ext_anchor_a) if trim else curve_a
            tb = _trim_or_extend_input(curve_b, pb, sol.pb3, sol.ext_mode_b, sol.ext_anchor_b) if trim else curve_b
            return CornerResult(seg, ta, tb)
    return _chamfer_general(
        curve_a, curve_b, dist_a, dist_b, trim, extend_other=ext_mode, pa=pa, pb=pb
    )


def _chamfer_general(
    curve_a, curve_b, dist_a, dist_b, trim, tol=1e-6, extend_other="Line", pa=None, pb=None
):
    near = _nearest()
    isc = _intersect()
    hits = [h for h in isc.curve_curve(curve_a, curve_b, tol) if not h.overlap]
    na = _nurbs_pack(curve_a)
    nb = _nurbs_pack(curve_b)
    if extend_other == "Smooth":
        allow_a = (pa is None) and not bool(curve_a.IsClosed)
        allow_b = (pb is None) and not bool(curve_b.IsClosed)
        sol = _native().chamfer_general_nurbs_smooth(
            *na, *nb, [(h.point, h.t_a, h.t_b) for h in hits],
            allow_a, allow_b, dist_a, dist_b,
        )
        seg = r3.LineCurve(r3.Point3d(*sol.pa3), r3.Point3d(*sol.pb3))
        if trim:
            ca = _apply_smooth_trim(curve_a, sol.ext_a, sol.pa3, sol.pb3, near)
            cb = _apply_smooth_trim(curve_b, sol.ext_b, sol.pb3, sol.pa3, near)
        else:
            ca, cb = curve_a, curve_b
        return CornerResult(seg, ca, cb)
    if not hits:
        raise ValueError("chamfer: the curves do not meet; there is no corner to cut")
    sol = _native().chamfer_general_nurbs(
        *na, *nb, [(h.point, h.t_a, h.t_b) for h in hits], dist_a, dist_b)
    seg = r3.LineCurve(r3.Point3d(*sol.pa3), r3.Point3d(*sol.pb3))
    ca = _trim_at_point(curve_a, sol.pa3, sol.pb3, near) if trim else curve_a
    cb = _trim_at_point(curve_b, sol.pb3, sol.pa3, near) if trim else curve_b
    return CornerResult(seg, ca, cb)


def fillet_curves(curve_a, curve_b, radius, trim=True, tol=1e-7, extend_other="Line", extend_arcs_by="Arc"):
    """Fillet arc of `radius` between two coplanar curves."""
    if radius <= 0:
        raise ValueError("fillet radius must be positive")
    ext_mode = _normalise_extend_other(extend_other)
    pa = _primitive(curve_a)
    pb = _primitive(curve_b)
    if pa is None or pb is None:
        return _fillet_general(
            curve_a, curve_b, radius, trim, tol, extend_other=ext_mode, pa=pa, pb=pb
        )
    if pa[0] == "line" and pb[0] == "line":
        return fillet_lines(curve_a, curve_b, radius, trim)
    if extend_arcs_by == "Line" and (pa[0] == "arc" or pb[0] == "arc"):
        sol = _native().fillet_primitives_ext(pa, pb, radius, tol, extend_arcs_by)
        arc = r3.NurbsCurve.CreateFromArc(
            r3.Arc(r3.Point3d(*sol.ta3), r3.Point3d(*sol.mid), r3.Point3d(*sol.tb3)))
        if arc is None:
            raise ValueError(
                "fillet: the tangent points coincide (the curves are tangent, so there "
                "is no corner to round at this radius)")
        ta = _trim_or_extend_input(curve_a, pa, sol.ta3, sol.ext_mode_a, sol.ext_anchor_a) if trim else curve_a
        tb = _trim_or_extend_input(curve_b, pb, sol.tb3, sol.ext_mode_b, sol.ext_anchor_b) if trim else curve_b
        return CornerResult(arc, ta, tb)
    sol = _native().fillet_primitives(pa, pb, radius, tol)
    arc = r3.NurbsCurve.CreateFromArc(
        r3.Arc(r3.Point3d(*sol.ta3), r3.Point3d(*sol.mid), r3.Point3d(*sol.tb3)))
    if arc is None:
        raise ValueError(
            "fillet: the tangent points coincide (the curves are tangent, so there "
            "is no corner to round at this radius)")
    ta = _trim_input(curve_a, pa, sol.ta3) if trim else curve_a
    tb = _trim_input(curve_b, pb, sol.tb3) if trim else curve_b
    return CornerResult(arc, ta, tb)


def _fillet_general(
    curve_a, curve_b, radius, trim, tol=1e-7, extend_other="Line", pa=None, pb=None
):
    near = _nearest()
    na = _nurbs_pack(curve_a)
    nb = _nurbs_pack(curve_b)
    if extend_other == "Smooth":
        allow_a = (pa is None) and not bool(curve_a.IsClosed)
        allow_b = (pb is None) and not bool(curve_b.IsClosed)
        sol = _native().fillet_general_nurbs_smooth(
            *na, *nb, allow_a, allow_b, radius, tol
        )
        arc = r3.NurbsCurve.CreateFromArc(
            r3.Arc(r3.Point3d(*sol.fa3), r3.Point3d(*sol.mid), r3.Point3d(*sol.fb3)))
        if arc is None:
            raise ValueError("fillet: the tangent points coincide; no corner at this radius")
        if trim:
            ta = _apply_smooth_trim(curve_a, sol.ext_a, sol.fa3, sol.fb3, near)
            tb = _apply_smooth_trim(curve_b, sol.ext_b, sol.fb3, sol.fa3, near)
        else:
            ta, tb = curve_a, curve_b
        return CornerResult(arc, ta, tb)
    sol = _native().fillet_general_nurbs(*na, *nb, radius, tol)
    arc = r3.NurbsCurve.CreateFromArc(
        r3.Arc(r3.Point3d(*sol.fa3), r3.Point3d(*sol.mid), r3.Point3d(*sol.fb3)))
    if arc is None:
        raise ValueError("fillet: the tangent points coincide; no corner at this radius")
    ta = _trim_at_point(curve_a, sol.fa3, sol.fb3, near) if trim else curve_a
    tb = _trim_at_point(curve_b, sol.fb3, sol.fa3, near) if trim else curve_b
    return CornerResult(arc, ta, tb)


def _fillet_newton(a, b, radius, O, e1, e2, seed, near, tol, iters=80):
    """Delegate single-seed Newton refinement to Rust (also called by `tangent_circle.py`)."""
    na = _nurbs_pack(a)
    nb = _nurbs_pack(b)
    sol = _native().fillet_newton_nurbs(*na, *nb, radius, O, e1, e2, seed, iters)
    if sol is None:
        return None
    return sol.centre, sol.fa3, sol.fb3


# --- SDK trimming & primitive extraction (host glue) -----------------------

def _trim_at_point(curve, foot3, other_foot3, near, tol=1e-9):
    """Shorten `curve` to END at its fillet tangent point `foot3`, keeping the
    piece whose far end is AWAY from the other curve's tangent point."""
    res = near.closest_point_on_curve(curve, foot3)
    try:
        split = curve.Split(res.t)
    except Exception:  # noqa: BLE001
        split = None
    if not split or len(split) < 2 or split[0] is None or split[1] is None:
        return curve

    def far_end_dist(piece):
        e = piece.PointAtEnd
        s = piece.PointAtStart
        cand = (e.X, e.Y, e.Z) if math.dist((s.X, s.Y, s.Z), foot3) < \
            math.dist((e.X, e.Y, e.Z), foot3) else (s.X, s.Y, s.Z)
        return math.dist(cand, other_foot3)

    return max(split[:2], key=far_end_dist)


def _trim_or_extend_input(curve, prim, pt3, ext_mode, ext_anchor):
    """Trim `curve` to `pt3`, or join a tangent line extension when `ext_mode != 0`."""
    nf = _native()
    if ext_mode == nf.EXT_MODE_NONE:
        return _trim_input(curve, prim, pt3)
    if ext_mode not in (nf.EXT_MODE_ARC_START_LINE, nf.EXT_MODE_ARC_END_LINE):
        raise ValueError(f"unsupported arc extension mode: {ext_mode!r}")
    if math.dist(ext_anchor, pt3) <= 1e-9:
        return curve
    at_end = ext_mode == nf.EXT_MODE_ARC_END_LINE
    seg = (r3.LineCurve(r3.Point3d(*ext_anchor), r3.Point3d(*pt3)) if at_end
           else r3.LineCurve(r3.Point3d(*pt3), r3.Point3d(*ext_anchor)))
    pc = r3.PolyCurve()
    for part in ((curve, seg) if at_end else (seg, curve)):
        if not pc.Append(part):
            raise ValueError("could not join tangent-line arc extension")
    if callable(getattr(pc, "RemoveNesting", None)):
        pc.RemoveNesting()
    return pc


def _trim_input(curve, prim, tan3):
    """Shorten a line or arc primitive to end at `tan3`, keeping the far-end portion."""
    if prim[0] == "line":
        p0, p1 = prim[1], prim[2]
        far = p0 if math.dist(p0, tan3) >= math.dist(p1, tan3) else p1
        return r3.LineCurve(r3.Point3d(*far), r3.Point3d(*tan3))
    if prim[0] == "circle":
        return curve
    center, R, plane, sa, ea = prim[1], prim[2], prim[3], prim[4], prim[5]
    X, Y = _pt(plane.XAxis), _pt(plane.YAxis)
    tan_angle = sa + ((_arc_angle(plane, center, tan3) - sa) % (2.0 * math.pi))
    start3 = _arc_point(center, R, X, Y, sa)
    end3 = _arc_point(center, R, X, Y, ea)
    far_angle = sa if math.dist(start3, tan3) >= math.dist(end3, tan3) else ea
    mid_angle = 0.5 * (far_angle + tan_angle)
    far3 = _arc_point(center, R, X, Y, far_angle)
    mid3 = _arc_point(center, R, X, Y, mid_angle)
    return r3.NurbsCurve.CreateFromArc(
        r3.Arc(r3.Point3d(*far3), r3.Point3d(*mid3), r3.Point3d(*tan3)))


def _primitive(curve):
    """('line', p0, p1) or ('circle'/'arc', center, radius, plane[, sa, ea]), or None."""
    arc = _try(curve, "TryGetArc")
    if arc is not None:
        if bool(arc.IsCircle):
            return ("circle", _pt(arc.Center), float(arc.Radius), arc.Plane)
        return ("arc", _pt(arc.Center), float(arc.Radius), arc.Plane,
                float(arc.StartAngle), float(arc.EndAngle))
    if _is_linear(curve):
        return ("line", _pt(curve.PointAtStart), _pt(curve.PointAtEnd))
    return None


def _try(curve, name):
    fn = getattr(curve, name, None)
    if fn is None:
        return None
    try:
        return fn()
    except Exception:  # noqa: BLE001
        return None


def _is_linear(curve):
    try:
        return bool(curve.IsLinear())
    except Exception:  # noqa: BLE001
        return False


def _pt(p):
    return (p.X, p.Y, p.Z)


def _curve_tangent(curve, t):
    d = curve.TangentAt(t)
    return (d.X, d.Y, d.Z)


def _arc_angle(plane, center, pt3):
    v = _sub(pt3, center)
    return math.atan2(_dot(v, _pt(plane.YAxis)), _dot(v, _pt(plane.XAxis)))


def _arc_point(center, R, X, Y, ang):
    c, s = math.cos(ang), math.sin(ang)
    return (center[0] + R * (c * X[0] + s * Y[0]),
            center[1] + R * (c * X[1] + s * Y[1]),
            center[2] + R * (c * X[2] + s * Y[2]))


# --- Joined-curve pick selection & adjacent-segment fillet -----------------

def segment_near(segments, point):
    """Index of the segment in `segments` nearest the world `point` (exact distance)."""
    if not segments:
        raise ValueError("the curve has no segments")
    near = _nearest()
    dists = [near.closest_point_on_curve(seg, point).distance for seg in segments]
    return min(range(len(dists)), key=dists.__getitem__)


def corner_for_picks(segments, closed, p0, p1):
    """``(i, j)``: the two segments of ONE joined curve meeting at the picked corner."""
    if not segments:
        raise ValueError("the curve has no segments")
    near = _nearest()
    d0 = [near.closest_point_on_curve(seg, p0).distance for seg in segments]
    d1 = [near.closest_point_on_curve(seg, p1).distance for seg in segments]
    starts = [_pt(seg.PointAtStart) for seg in segments]
    ends = [_pt(seg.PointAtEnd) for seg in segments]
    return _native().pick_corner(d0, d1, bool(closed), starts, ends, p0, p1)


def fillet_adjacent_segments(segments, closed, i, j, radius, trim=True, near=None, extend_arcs_by="Arc"):
    """Fillet the corner between segments `i` and `j` of ONE joined curve."""
    n = len(segments)
    first, second = _native().validate_adjacent_pair(n, bool(closed), i, j)
    res = fillet_curves(segments[first], segments[second], radius, trim, extend_arcs_by=extend_arcs_by)
    if closed and n == 2 and near is not None:
        c0 = _pt(segments[0].PointAtEnd)
        c1 = _pt(segments[1].PointAtEnd)
        mid = _pt(res.curve.PointAt(res.curve.Domain.Mid))
        _native().validate_adjacent_pair(n, True, i, j, c0, c1, near, mid)
    if not trim:
        return res.curve, list(segments)
    rest = [s for k, s in enumerate(segments) if k not in (first, second)]
    return res.curve, rest + [res.trimmed_a, res.curve, res.trimmed_b]


# --- Compatibility shims for narwhal3d/tangent_circle.py (retired in #302) -

def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0])


def _unit(v):
    m = math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
    return (0.0, 0.0, 0.0) if m < 1e-15 else (v[0] / m, v[1] / m, v[2] / m)


def _rot90(v2):
    return (-v2[1], v2[0])


def _proj(P, O, e1, e2):
    d = _sub(P, O)
    return (_dot(d, e1), _dot(d, e2))


def _proj2(v3, e1, e2):
    return (_dot(v3, e1), _dot(v3, e2))


def _from_plane(xy, O, e1, e2):
    return (O[0] + xy[0] * e1[0] + xy[1] * e2[0],
            O[1] + xy[0] * e1[1] + xy[1] * e2[1],
            O[2] + xy[0] * e1[2] + xy[1] * e2[2])


def _common_plane(pa, pb):
    for p in (pa, pb):
        if p[0] in ("circle", "arc"):
            pl = p[3]
            return (_pt(pl.Origin), _pt(pl.XAxis), _pt(pl.YAxis), _pt(pl.ZAxis))
    da = _unit(_sub(pa[2], pa[1]))
    db = _unit(_sub(pb[2], pb[1]))
    n = _unit(_cross(da, db))
    if n == (0.0, 0.0, 0.0):
        n = (0.0, 0.0, 1.0)
    e1 = da if da != (0.0, 0.0, 0.0) else (1.0, 0.0, 0.0)
    return (pa[1], e1, _unit(_cross(n, e1)), n)


def _to_plane(prim, O, e1, e2):
    if prim[0] == "line":
        return ("line", _proj(prim[1], O, e1, e2), _proj(prim[2], O, e1, e2))
    return ("circle", _proj(prim[1], O, e1, e2), prim[2])


def _offset_loci(prim, r):
    if prim[0] == "line":
        p0, p1 = prim[1], prim[2]
        vx, vy = p1[0] - p0[0], p1[1] - p0[1]
        m = math.hypot(vx, vy)
        d = (0.0, 0.0) if m < 1e-15 else (vx / m, vy / m)
        nrm = (-d[1], d[0])
        return [("line", (p0[0] + nrm[0] * r, p0[1] + nrm[1] * r), d),
                ("line", (p0[0] - nrm[0] * r, p0[1] - nrm[1] * r), d)]
    center, R = prim[1], prim[2]
    loci = [("circle", center, R + r)]
    if R - r > 1e-9:
        loci.append(("circle", center, R - r))
    return loci


def _locus_intersections(ca, cb):
    if ca[0] == "line" and cb[0] == "line":
        (ax, ay), (adx, ady) = ca[1], ca[2]
        (bx, by), (bdx, bdy) = cb[1], cb[2]
        det = adx * (-bdy) - ady * (-bdx)
        if abs(det) < 1e-12:
            return []
        t = ((bx - ax) * (-bdy) - (by - ay) * (-bdx)) / det
        return [(ax + adx * t, ay + ady * t)]
    if ca[0] == "line" and cb[0] == "circle":
        line, center, R = ca, cb[1], cb[2]
    elif ca[0] == "circle" and cb[0] == "line":
        line, center, R = cb, ca[1], ca[2]
    else:
        c0, R0, c1, R1 = ca[1], ca[2], cb[1], cb[2]
        dx, dy = c1[0] - c0[0], c1[1] - c0[1]
        d = math.hypot(dx, dy)
        if d < 1e-12 or d > R0 + R1 + 1e-9 or d < abs(R0 - R1) - 1e-9:
            return []
        a = (R0 * R0 - R1 * R1 + d * d) / (2.0 * d)
        h = math.sqrt(max(R0 * R0 - a * a, 0.0))
        mx, my = c0[0] + a * dx / d, c0[1] + a * dy / d
        ox, oy = -dy / d * h, dx / d * h
        return [(mx + ox, my + oy), (mx - ox, my - oy)]
    (px, py), (dx, dy) = line[1], line[2]
    fx, fy = px - center[0], py - center[1]
    b = 2.0 * (fx * dx + fy * dy)
    disc = b * b - 4.0 * (fx * fx + fy * fy - R * R)
    if disc < -1e-9:
        return []
    root = math.sqrt(max(disc, 0.0))
    return [(px + dx * s, py + dy * s) for s in ((-b + root) / 2.0, (-b - root) / 2.0)]


def _tangent_point(prim2d, c):
    if prim2d[0] == "line":
        p0, p1 = prim2d[1], prim2d[2]
        vx, vy = p1[0] - p0[0], p1[1] - p0[1]
        m = math.hypot(vx, vy)
        d = (0.0, 0.0) if m < 1e-15 else (vx / m, vy / m)
        s = (c[0] - p0[0]) * d[0] + (c[1] - p0[1]) * d[1]
        return (p0[0] + d[0] * s, p0[1] + d[1] * s)
    center, R = prim2d[1], prim2d[2]
    vx, vy = c[0] - center[0], c[1] - center[1]
    m = math.hypot(vx, vy)
    return None if m < 1e-12 else (center[0] + vx / m * R, center[1] + vy / m * R)


def _on_input(prim, pt3, tol):
    if prim[0] == "line":
        p0, p1 = prim[1], prim[2]
        d = _sub(p1, p0)
        dd = _dot(d, d)
        return dd >= 1e-18 and -1e-9 <= _dot(_sub(pt3, p0), d) / dd <= 1.0 + 1e-9
    if prim[0] == "circle":
        return True
    center, plane, sa, ea = prim[1], prim[3], prim[4], prim[5]
    rel = (_arc_angle(plane, center, pt3) - sa) % (2.0 * math.pi)
    return rel <= (ea - sa) + 1e-9
