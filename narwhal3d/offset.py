"""Curve offset in a plane (pure: rhino3dm only, no bpy).

rhino3dm has no `Curve.Offset`. the reference CAD application's Offset command offers these options; this module
builds only the geometry:

    Distance        the offset distance
    Loose  Yes|No   Yes offsets edit points (segments break at corners); No offsets
                    within Tolerance (more control points)
    Corner          Sharp | Round | Smooth | Chamfer  -- how convex corners are filled
    Trim   Yes|No   trim self-intersections at corners
    ThroughPoint    offset through a picked point instead of a distance
    Tolerance       offset tolerance (0 = document tolerance)
    BothSides       offset on both sides
    InCPlane        offset in the CPlane instead of the curve's own plane
    Cap    None|Flat|Round   close the gap at open ends
    OutputLayer     Current | Input

An exact NURBS offset does not exist in general -- the offset of
a NURBS curve is usually NOT a NURBS curve, so every CAD system APPROXIMATES it to
a tolerance. Here the EXACT cases are built exactly (a line -> a line, a
circle/arc -> a concentric circle/arc with radius +/- d, a polyline -> a polyline
or polycurve with Sharp/Chamfer/Round/Smooth corners and optional Flat/Round
open-end caps computed in Rust `native_offset_corners`), and the general NURBS
case is either a `Loose=Yes` edit-point offset (polylines/polycurves offset
segments independently and break apart at corners; smooth NURBS preserve degree
and knots) or a fitted approximation whose ACHIEVED maximum deviation from the
true offset locus is measured and reported. Where an offset runs past the radius
of curvature it cusps at the parameters where the radius equals the distance;
those cusps are kept as kinks and the offset may double back on itself, as the
reference's Trim=No does.
"""
import math

import rhino3dm as r3


class OffsetResult:
    __slots__ = ("curve", "exact", "max_deviation", "warning", "curves")

    def __init__(self, curve, exact, max_deviation=0.0, warning="", curves=None):
        self.curve = curve
        self.exact = exact
        self.max_deviation = max_deviation
        self.warning = warning
        if curves is not None:
            self.curves = tuple(curves)
        elif curve is not None:
            self.curves = (curve,)
        else:
            self.curves = ()

    def __repr__(self):
        kind = "exact" if self.exact else f"approx dev={self.max_deviation:.2e}"
        w = f" WARNING: {self.warning}" if self.warning else ""
        return f"OffsetResult({'None' if self.curve is None else type(self.curve).__name__}, {kind}){w}"


def curve_offset(curve, distance, normal=(0.0, 0.0, 1.0), corner="Sharp",
                 tolerance=1e-3, *, loose=False, trim=True, cap="None"):
    """Offset `curve` by `distance` in the plane with the given `normal`.

    Positive `distance` offsets toward ``cross(normal, tangent)`` (the curve's
    left when looking along +normal); negative offsets the other side. Returns an
    `OffsetResult`; `.curve` is None when the offset is degenerate or refused,
    with `.warning` saying why.
    """
    n = _unit(normal)
    style = str(corner).lower()
    if style not in ("sharp", "chamfer", "round", "smooth"):
        return OffsetResult(None, True, 0.0, f"unsupported corner style '{corner}'")
    cap_style = str(cap or "None").lower()
    if cap_style not in ("none", "flat", "round"):
        return OffsetResult(None, True, 0.0, f"unsupported cap style '{cap}'")
    if cap_style != "none" and bool(curve.IsClosed):
        return OffsetResult(None, True, 0.0,
                            "Offset: Cap cannot be applied to a closed curve")
    if abs(distance) < 1e-15:
        if cap_style != "none":
            return OffsetResult(None, True, 0.0,
                                "Offset: Cap requires a non-zero offset distance")
        return OffsetResult(curve.Duplicate(), True, 0.0, "")

    if loose:
        res = _offset_loose(curve, distance, n, tolerance)
    else:
        circle = curve.TryGetCircle()
        if circle is not None:
            res = _offset_circle(curve, circle, distance, n, tolerance)
        else:
            arc = curve.TryGetArc()
            if arc is not None:
                res = _offset_arc(curve, arc, distance, n, tolerance)
            elif _is_linear(curve):
                res = _offset_line(curve, distance, n)
            else:
                verts = _polyline_verts(curve)
                if verts is not None and len(verts) >= 2:
                    res = _offset_polyline(verts, distance, n, corner, trim=trim)
                elif style == "round" and trim:
                    segs = _line_arc_polycurve_segments(curve)
                    if segs is not None:
                        res = _offset_line_arc_polycurve(
                            segs, distance, n, corner, trim=trim, closed=bool(curve.IsClosed)
                        )
                    else:
                        return OffsetResult(
                            None, False, 0.0,
                            f"Offset: Corner={corner} on non-polyline curves is not implemented yet",
                        )
                elif style in ("round", "smooth", "chamfer"):
                    return OffsetResult(
                        None, False, 0.0,
                        f"Offset: Corner={corner} on non-polyline curves is not implemented yet",
                    )
                elif not trim:
                    return OffsetResult(
                        None, False, 0.0,
                        "Offset: Trim=No on non-polyline curves is not implemented yet",
                    )
                else:
                    res = _offset_free_form_approx(curve, distance, n, tolerance)

    if cap_style != "none" and res.curve is not None:
        if len(res.curves) > 1:
            return OffsetResult(
                None, res.exact, res.max_deviation,
                "Offset: Cap cannot be applied when Loose breaks the curve into separate segments",
            )
        try:
            capped = cap_offset_pair(curve, res.curve, cap_style)
        except (ValueError, RuntimeError) as exc:
            return OffsetResult(None, res.exact, res.max_deviation, str(exc))
        return OffsetResult(capped, res.exact, res.max_deviation, res.warning)
    return res


# ---------------------------------------------------------------------------
# exact cases
# ---------------------------------------------------------------------------

def _offset_circle(curve, circle, distance, n, tolerance):
    r = circle.Radius
    center = (circle.Center.X, circle.Center.Y, circle.Center.Z)
    p0 = _pt(curve.PointAt(curve.Domain.T0))
    q = _offset_point(curve, curve.Domain.T0, distance, n)
    new_r = _signed_radius(center, p0, q)
    if new_r <= tolerance:
        return OffsetResult(None, True, 0.0,
                            f"inward offset {abs(distance)} >= radius {r}; the "
                            f"offset degenerates (the reference CAD application trims these)")
    circle.Radius = new_r
    return OffsetResult(r3.NurbsCurve.CreateFromCircle(circle), True, 0.0, "")


def _offset_arc(curve, arc, distance, n, tolerance):
    r = arc.Radius
    center = (arc.Center.X, arc.Center.Y, arc.Center.Z)
    p0 = _pt(curve.PointAt(curve.Domain.T0))
    q = _offset_point(curve, curve.Domain.T0, distance, n)
    new_r = _signed_radius(center, p0, q)
    if new_r <= tolerance:
        return OffsetResult(None, True, 0.0,
                            f"inward offset {abs(distance)} >= radius {r}; "
                            f"degenerate")
    arc.Radius = new_r
    return OffsetResult(r3.NurbsCurve.CreateFromArc(arc), True, 0.0, "")


def _signed_radius(center, on_curve_point, offset_point):
    """New radius of a concentric offset, NEGATIVE when the offset crossed the
    centre (an inward offset larger than the radius), so the caller can reject it
    instead of returning the flipped-to-the-other-side circle."""
    radial = _sub(on_curve_point, center)
    qv = _sub(offset_point, center)
    qr = math.sqrt(qv[0] * qv[0] + qv[1] * qv[1] + qv[2] * qv[2])
    return qr if _dot(qv, radial) >= 0.0 else -qr


def _offset_line(curve, distance, n):
    t = curve.TangentAt(curve.Domain.T0)
    d = _unit(_cross(n, (t.X, t.Y, t.Z)))
    a = _add(_pt(curve.PointAtStart), _scale(d, distance))
    b = _add(_pt(curve.PointAtEnd), _scale(d, distance))
    return OffsetResult(r3.LineCurve(r3.Point3d(*a), r3.Point3d(*b)), True, 0.0, "")


def _native_offset_corners():
    if __package__:
        from . import native_offset_corners
        return native_offset_corners
    import importlib.util
    import os
    import sys
    name = "narwhal3d_native_offset_corners"
    if name not in sys.modules:
        spec = importlib.util.spec_from_file_location(
            name, os.path.join(os.path.dirname(__file__), "native_offset_corners.py"))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        sys.modules[name] = module
    return sys.modules[name]


def _segment_to_curve(spec):
    """Build an exact ``rhino3dm`` curve from a Rust ``offset_corners`` spec."""
    kind = spec[0]
    if kind == "line":
        return r3.LineCurve(r3.Point3d(*spec[1]), r3.Point3d(*spec[2]))
    if kind == "arc":
        arc = r3.Arc(r3.Point3d(*spec[1]), r3.Point3d(*spec[2]), r3.Point3d(*spec[3]))
        crv = r3.NurbsCurve.CreateFromArc(arc)
        if crv is None:
            raise ValueError("degenerate circular arc")
        return crv
    if kind == "smooth_bezier":
        # Exact degree-3 clamped Bezier (4 control points) matching the
        # reference CAD application's "degree 3 tangent segment" for Smooth.
        cps = spec[1]
        crv = r3.NurbsCurve(3, False, 4, 4)
        for i, pt in enumerate(cps):
            crv.Points[i] = r3.Point4d(*pt, 1.0)
        for i, kv in enumerate((0.0, 0.0, 0.0, 1.0, 1.0, 1.0)):
            crv.Knots[i] = kv
        return crv
    raise ValueError(f"unsupported segment kind: {kind!r}")


def _build_curve_from_segments(segments):
    """Assemble exact Rust segment specs into a ``PolylineCurve`` or ``PolyCurve``."""
    if not segments:
        return None
    if all(s[0] == "line" for s in segments):
        pts = [segments[0][1], segments[0][2]]
        for seg in segments[1:]:
            if _dist(pts[-1], seg[1]) > 1e-9:
                pts.append(seg[1])
            pts.append(seg[2])
        return _polyline_curve(pts)
    pc = r3.PolyCurve()
    for seg in segments:
        pc.Append(_segment_to_curve(seg))
    return pc


def cap_offset_pair(first_curve, second_curve, cap="Flat"):
    """Close two open offset curves into one closed exact ``PolyCurve`` using Rust caps.

    DERIVED: BothSides=No joins the original curve and its single offset; BothSides=Yes
    joins the +distance and -distance offset curves. Python only extracts endpoints/tangents
    and builds the ``rhino3dm.PolyCurve`` from Rust's closed-loop plan.
    """
    cap_style = str(cap).lower()
    if cap_style not in ("flat", "round"):
        raise ValueError(f"unsupported cap style '{cap}'")
    # rhino3dm.Curve owns endpoints, tangents, IsClosed, Duplicate, Reverse, and PolyCurve.Append.
    reverse_second, is_closed, end_spec, start_spec = _native_offset_corners().offset_cap_pair(
        _pt(first_curve.PointAtStart),
        _pt(first_curve.PointAtEnd),
        _pt(first_curve.TangentAtStart),
        _pt(first_curve.TangentAtEnd),
        bool(first_curve.IsClosed),
        _pt(second_curve.PointAtStart),
        _pt(second_curve.PointAtEnd),
        _pt(second_curve.TangentAtStart),
        _pt(second_curve.TangentAtEnd),
        bool(second_curve.IsClosed),
        cap=cap_style,
    )
    if not is_closed:
        raise RuntimeError("Offset: capped polycurve failed Rust closure verification")

    pc = r3.PolyCurve()
    pc.Append(first_curve.Duplicate())
    pc.Append(_segment_to_curve(end_spec))
    other = second_curve.Duplicate()
    if reverse_second:
        other.Reverse()
    pc.Append(other)
    pc.Append(_segment_to_curve(start_spec))
    if not bool(pc.IsClosed):
        raise RuntimeError("Offset: capped polycurve failed rhino3dm closure verification")
    return pc


def _offset_loose(curve, distance, n, tolerance=1e-3):
    """Loose=Yes: offset polyline/polycurve segments individually (segments
    break apart at corners) and move smooth NURBS edit-point normals in Rust,
    preserving exact degree, rationality, weights, and knots."""
    circle = curve.TryGetCircle()
    if circle is not None:
        return _offset_circle(curve, circle, distance, n, tolerance)
    arc = curve.TryGetArc()
    if arc is not None:
        return _offset_arc(curve, arc, distance, n, tolerance)
    if _is_linear(curve):
        return _offset_line(curve, distance, n)

    verts = _polyline_verts(curve)
    if verts is not None and len(verts) >= 2:
        closed = _dist(verts[0], verts[-1]) < 1e-9
        try:
            segs = _native_offset_corners().offset_loose_polyline(
                verts, n, distance, closed=closed
            )
        except (ValueError, RuntimeError) as exc:
            return OffsetResult(None, True, 0.0, str(exc))
        curves = [_segment_to_curve(seg) for seg in segs]
        if not curves:
            return OffsetResult(None, True, 0.0, "degenerate loose polyline offset")
        return OffsetResult(curves[0], True, 0.0, "", curves=tuple(curves))

    if isinstance(curve, r3.PolyCurve) and curve.SegmentCount >= 2:
        out_curves = []
        all_exact = True
        worst_dev = 0.0
        for i in range(curve.SegmentCount):
            seg = curve.SegmentCurve(i)
            if seg is None:
                continue
            sub = _offset_loose(seg, distance, n, tolerance)
            if sub.curve is None:
                return OffsetResult(None, False, 0.0, sub.warning or "degenerate segment")
            out_curves.extend(sub.curves)
            all_exact = all_exact and sub.exact
            worst_dev = max(worst_dev, sub.max_deviation)
        if not out_curves:
            return OffsetResult(None, False, 0.0, "empty polycurve")
        return OffsetResult(
            out_curves[0], all_exact, worst_dev,
            "" if all_exact else "loose edit-point offset",
            curves=tuple(out_curves),
        )

    nurbs = curve if isinstance(curve, r3.NurbsCurve) else curve.ToNurbsCurve()
    if nurbs is None or len(nurbs.Points) < 2:
        return OffsetResult(None, False, 0.0, "cannot convert curve to NURBS for Loose offset")
    rational = bool(nurbs.IsRational)
    pts = []
    weights = []
    for i in range(len(nurbs.Points)):
        p = nurbs.Points[i]
        w = float(p.W) if rational else 1.0
        if rational and abs(w) < 1e-15:
            return OffsetResult(None, False, 0.0, "degenerate zero control-point weight")
        pts.append((p.X / w, p.Y / w, p.Z / w) if rational else (p.X, p.Y, p.Z))
        weights.append(w)

    knots = [float(nurbs.Knots[i]) for i in range(len(nurbs.Knots))]
    deg = int(nurbs.Degree)
    dom = nurbs.Domain
    tangents = []
    for i in range(len(pts)):
        g = _greville(knots, i, deg) if deg >= 1 and i + deg <= len(knots) else dom.T0
        g = min(max(g, dom.T0), dom.T1)
        tangents.append(_pt(nurbs.TangentAt(g)))

    try:
        moved = _native_offset_corners().offset_loose_points(
            pts, tangents, n, distance, closed=bool(nurbs.IsClosed)
        )
    except (ValueError, RuntimeError) as exc:
        return OffsetResult(None, False, 0.0, str(exc))
    out = r3.NurbsCurve(3, rational, nurbs.Order, len(moved))
    for i, (pt, w) in enumerate(zip(moved, weights)):
        if rational:
            out.Points[i] = r3.Point4d(pt[0] * w, pt[1] * w, pt[2] * w, w)
        else:
            out.Points[i] = r3.Point4d(pt[0], pt[1], pt[2], 1.0)
    for i in range(len(nurbs.Knots)):
        out.Knots[i] = nurbs.Knots[i]
    exact = _is_linear(curve)
    dev = 0.0 if exact else _offset_deviation(curve, out, distance, n)
    return OffsetResult(out, exact, dev, "" if exact else "loose edit-point offset")


def _offset_polyline(verts, distance, n, corner, *, trim=True):
    closed = _dist(verts[0], verts[-1]) < 1e-9
    style = corner.lower()
    try:
        segs = _native_offset_corners().offset_polyline(
            verts, n, distance, corner=style, trim=trim, closed=closed
        )
    except (ValueError, RuntimeError) as exc:
        return OffsetResult(None, True, 0.0, str(exc))
    built = _build_curve_from_segments(segs)
    if built is None:
        return OffsetResult(None, True, 0.0, "degenerate polyline offset")
    return OffsetResult(built, True, 0.0, "")


def _offset_line_arc_polycurve(segs, distance, n, corner, *, trim=True, closed=False):
    style = corner.lower()
    try:
        out_segs = _native_offset_corners().offset_polycurve(
            segs, n, distance, corner=style, trim=trim, closed=closed
        )
    except (ValueError, RuntimeError) as exc:
        return OffsetResult(None, True, 0.0, str(exc))
    built = _build_curve_from_segments(out_segs)
    if built is None:
        return OffsetResult(None, True, 0.0, "degenerate line/arc polycurve offset")
    return OffsetResult(built, True, 0.0, "")


# ---------------------------------------------------------------------------
# general (approximate) case
# ---------------------------------------------------------------------------

def _offset_free_form_approx(curve, distance, n, tolerance, max_samples=512):
    """Approximate a free-form NURBS offset and report the achieved deviation.

    A general cubic offset is not polynomial. Smooth single NURBS curves first
    use a compact cubic interpolant, refined against true offset targets in Rust. A
    refusal by name is returned as is; where no compact fit meets the tolerance (or
    the curve is not a NurbsCurve of degree >= 2), the control-polygon refinement and
    its nearest validation run. Results remain honestly approximate."""
    compact = _compact_offset(curve, distance, n, tolerance)
    if compact is not None:
        return compact
    return _offset_control_polygon_approx(curve, distance, n, tolerance, max_samples)


def _offset_control_polygon_approx(curve, distance, n, tolerance, max_samples=512):
    """Compatibility route; sampling points are control points, not interpolation data."""
    d = curve.Domain
    count = 48
    best = None
    while count <= max_samples:
        pts = [_offset_point(curve, d.T0 + (d.T1 - d.T0) * i / count, distance, n)
               for i in range(count + 1)]
        degree = 3 if len(pts) > 3 else 1
        fit = r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(*p) for p in pts], degree)
        if fit is None:
            fit = _polyline_curve(pts)
        dev = _offset_deviation(curve, fit, distance, n)
        best = (fit, dev)
        if dev <= tolerance:
            return OffsetResult(fit, False, dev, "")
        count *= 2
    fit, dev = best
    return OffsetResult(fit, False, dev,
                        f"offset approximated to {dev:.3e} > tolerance {tolerance}")


_BOUNDARY_REFUSAL = ("boundary-preserving free-form offset could not meet tolerance; "
                     "larger sharp-corner treatment is not implemented yet")


def _compact_offset(curve, distance, n, tolerance):
    """OURS: a cubic interpolant of TRUE offset targets, fitted and validated in Rust
    (`native_nearest.offset_fit`, native/pure_core/src/offset.rs): None where no smooth fit
    meets the tolerance, or an `OffsetResult` with no curve where the offset is refused by
    name. C0 knots, cusps and kinked seams are fitted piecewise with their boundaries kept.
    Rational INPUT is never rebuilt/mutated; a general offset is non-rational and
    approximate. Exact primitive paths never reach here."""
    if not isinstance(curve, r3.NurbsCurve) or curve.Degree < 2:
        return None
    try:
        from . import native_nearest
    except ImportError:  # support direct-file loading outside the package
        import native_nearest
    native = native_nearest.offset_fit(curve, distance, n, tolerance)
    if not native:
        return None
    fit, dev = native
    if fit is None:
        return OffsetResult(None, False, 0.0, dev or _BOUNDARY_REFUSAL)
    return OffsetResult(fit, False, dev, "")


def _offset_deviation(curve, fit, distance, n, samples=200):
    native = _native_deviation(curve, fit, distance, n, samples)
    if native is not None:
        return native
    d = curve.Domain
    worst = 0.0
    for i in range(samples + 1):
        target = _offset_point(curve, d.T0 + (d.T1 - d.T0) * i / samples, distance, n)
        worst = max(worst, _dist_point_to_curve(fit, target))
    return worst


def _native_deviation(curve, fit, distance, n, samples):
    """The same max deviation, each nearest point found by the Rust search on the fit's NURBS
    form: one `nearest.PreparedCurve(fit)` per check, one native query per target.

    OURS (correctness): the native distance is to `fit.PointAt(t)` at the point it finds, which
    is the global nearest, so it can be LOWER than the legacy scan's where that scan settled in
    a farther basin (a cusp). A lower deviation is a truer one, not a relaxed tolerance, and the
    sampling, the tolerance and the refinement schedule are unchanged. A cusp can therefore be
    accepted with fewer samples.

    Returns None, so the caller runs the legacy scan for the whole check, when the native library
    is missing or any query declines: a partly native measurement is not the same measurement.
    """
    try:
        from . import nearest, native_nearest
    except ImportError:  # support direct-file loading outside the package
        import nearest
        import native_nearest
    if not isinstance(fit, r3.NurbsCurve) or not native_nearest.available():
        return None
    before = native_nearest._native_calls
    prepared = nearest.PreparedCurve(fit)
    d = curve.Domain
    worst = 0.0
    for i in range(samples + 1):
        target = _offset_point(curve, d.T0 + (d.T1 - d.T0) * i / samples, distance, n)
        worst = max(worst, prepared.closest(target).distance)
        if native_nearest._native_calls - before != i + 1:
            return None
    return worst


# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------

def _offset_point(curve, t, distance, n):
    p = curve.PointAt(t)
    tan = curve.TangentAt(t)
    d = _unit(_cross(n, (tan.X, tan.Y, tan.Z)))
    return _add((p.X, p.Y, p.Z), _scale(d, distance))


def _polyline_curve(pts):
    return r3.PolylineCurve([r3.Point3d(*p) for p in pts])


def _is_linear(curve):
    try:
        return bool(curve.IsLinear())
    except Exception:  # noqa: BLE001
        return False


def _polyline_verts(curve):
    try:
        if isinstance(curve, r3.PolylineCurve):
            return [_pt(curve.Point(i)) for i in range(curve.PointCount)]
        if curve.IsPolyline():
            pl = curve.TryGetPolyline()
            if pl is not None:
                return [_pt(p) for p in pl]
    except Exception:  # noqa: BLE001
        return None
    return None


def _line_arc_polycurve_segments(curve):
    """Extract exact line/arc segment specs from a joined ``rhino3dm.PolyCurve``."""
    if not isinstance(curve, r3.PolyCurve) or curve.SegmentCount < 2:
        return None
    if bool(curve.HasGap):
        return None
    specs = []
    for i in range(curve.SegmentCount):
        seg = curve.SegmentCurve(i)
        if seg is None:
            return None
        if _is_linear(seg):
            specs.append(("line", _pt(seg.PointAtStart), _pt(seg.PointAtEnd)))
            continue
        if seg.TryGetCircle() is None and seg.TryGetArc() is not None:
            dom = seg.Domain
            mid = _pt(seg.PointAt(0.5 * (dom.T0 + dom.T1)))
            specs.append(("arc", _pt(seg.PointAtStart), mid, _pt(seg.PointAtEnd)))
            continue
        return None
    return specs


def _dist_point_to_curve(curve, p, samples=200):
    d = curve.Domain
    best_t, best = d.T0, math.inf
    for i in range(samples + 1):
        t = d.T0 + (d.T1 - d.T0) * i / samples
        q = curve.PointAt(t)
        dd = math.dist(p, (q.X, q.Y, q.Z))
        if dd < best:
            best, best_t = dd, t
    step = (d.T1 - d.T0) / samples
    lo, hi = max(d.T0, best_t - step), min(d.T1, best_t + step)

    def at(t):
        q = curve.PointAt(t)
        return math.dist(p, (q.X, q.Y, q.Z))

    gr = (math.sqrt(5.0) - 1.0) / 2.0
    c1, c2 = hi - gr * (hi - lo), lo + gr * (hi - lo)
    f1, f2 = at(c1), at(c2)
    for _ in range(50):
        if hi - lo < 1e-15:
            break
        if f1 < f2:
            hi, c2, f2 = c2, c1, f1
            c1 = hi - gr * (hi - lo)
            f1 = at(c1)
        else:
            lo, c1, f1 = c1, c2, f2
            c2 = lo + gr * (hi - lo)
            f2 = at(c2)
    return at(0.5 * (lo + hi))


def _pt(p):
    return (p.X, p.Y, p.Z)


def _add(a, b):
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _scale(a, s):
    return (a[0] * s, a[1] * s, a[2] * s)


def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0])


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _dist(a, b):
    return math.dist(a, b)


def _unit(v):
    m = math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
    if m < 1e-15:
        return (0.0, 0.0, 0.0)
    return (v[0] / m, v[1] / m, v[2] / m)


# ===========================================================================
# Surface.Offset -- a fitted approximation along the normal
#
# Surface.Offset is ABSENT in rhino3dm (measured). Offsetting a NURBS surface
# EXACTLY is not generally possible (the true offset of a NURBS is not a NURBS),
# so this is a FITTED approximation, exactly as the curve offset above is -- the
# achieved deviation is measured and reported, and it is never presented as
# exact except for a plane (whose offset IS a parallel plane). Method: move each
# control point along the surface normal at its Greville parameter by `distance`
# (exact for a plane, whose normal is constant); a coarse control net is refined
# by knot insertion until the sampled deviation meets the tolerance. The loop runs
# in Rust (native/pure_core/src/surface_offset.rs, native_nearest.surface_offset_fit);
# a surface it cannot decide exactly is refused by name. An offset that inverts the
# surface (|d| past the radius of curvature -- e.g. a cylinder with d < -r) is
# REFUSED, not built.
# ===========================================================================

def surface_offset(surface, distance, tolerance=1e-2, max_refine=6):
    """Offset `surface` by a signed `distance` along its normal (OffsetSrf).

    Returns an `OffsetResult` whose `.curve` field holds the offset SURFACE (the
    result type is shared with the curve offset). `.exact` is True only for a
    plane; otherwise `.max_deviation` is the measured worst error over a sample
    grid, within `tolerance` when achievable. `.curve` is None with a warning when
    the offset inverts the surface or Rust refuses it by name.
    """
    ns = surface
    if not (hasattr(ns, "Points") and hasattr(ns.Points, "CountU")):
        try:
            ns = surface.ToNurbsSurface()
        except Exception:  # noqa: BLE001
            return OffsetResult(None, False, 0.0, "not a NURBS surface")
    if abs(distance) < 1e-15:
        return OffsetResult(ns.Duplicate(), True, 0.0, "")

    planar = False
    try:
        planar = bool(ns.IsPlanar())
    except Exception:  # noqa: BLE001
        pass

    try:
        from . import native_nearest
    except ImportError:  # support direct-file loading outside the package
        import native_nearest
    off, dev, within = native_nearest.surface_offset_fit(ns, distance, tolerance, max_refine)
    if off is None:
        if isinstance(dev, str):
            return OffsetResult(None, False, 0.0, dev)
        return OffsetResult(None, False, 0.0,
                            "offset inverts the surface (|distance| exceeds "
                            "the radius of curvature); refused")
    if within:
        return OffsetResult(off, planar, dev, "")
    return OffsetResult(off, planar, dev,
                        f"surface offset approximated to {dev:.3e} > "
                        f"tolerance {tolerance}")


def _greville(knots, i, degree):
    return sum(knots[i:i + degree]) / float(degree)
