"""`Extend` a curve's end (rhino3dm SDK boundary; computation in Rust `pure_core`).

`Curve.Extend` does not exist in rhino3dm 8.35.0, nor do `ExtendByLine`,
`ExtendByArc`, or `Append` methods on a curve. All Extend computation (style
dispatch, end/style/join normalization, line/polyline extension, same-radius arc
widening and continuation with full-turn guard, Merge/Yes/No output planning,
and arc orientation checks) lives in `native/pure_core/src/extend.rs` and
`native/pure_core/src/curve_extend.rs` via `native_extend.py`. This module
retains only `rhino3dm` SDK reads and exact curve construction / `PolyCurve`
joining.
"""
from __future__ import annotations

import math

import rhino3dm as r3

try:                                  # normal import, inside the addon package
    from . import native_extend, units
except ImportError:                   # supports direct file-path loading
    import native_extend
    import units


STYLES = ("Natural", "Line", "Arc", "Smooth")
JOIN_MODES = ("Merge", "Yes", "No")
ENDS = ("Start", "End")
MAX_ARC_SPAN = 2.0 * math.pi


def default_tolerance():
    """The document's absolute tolerance, in model units."""
    return units.document_tolerance()


def end_segment(curve, end="End"):
    """Return the end segment of a `PolyCurve`, or `curve` itself."""
    _, which = native_extend.parse_end(end)
    return _read_end_segment(curve, which)


def end_arc(curve, end="End"):
    """Return `TryGetArc()` on the curve's end segment, or None."""
    seg = end_segment(curve, end)
    return _try(seg, "TryGetArc")


def natural_style_for(curve, end="End"):
    """Which style `Natural` resolves to for this curve and end (`Line`, `Arc`, `Smooth`)."""
    _, which = native_extend.parse_end(end)
    seg = _read_end_segment(curve, which)
    return native_extend.natural_style(_segment_kind(seg))


def plan_extend_output(end, join="Merge"):
    """Return the Rust output-assembly plan for `(end, join)`."""
    _, which = native_extend.parse_end(end)
    _, join_mode = native_extend.parse_join(join)
    return native_extend.plan_output(which, join_mode)


def project_dynamic_length(curve, end, picked_point, style="Natural"):
    """Project `picked_point` onto the curve's extension line or arc via Rust."""
    _, which = native_extend.parse_end(end)
    if _is_closed(curve):
        raise ValueError(
            "a closed curve has no end to extend. the reference CAD application's Extend asks you to "
            "\"Select a curve ... near the end\"; a closed curve has none. Split "
            "it first if you meant to open it -- this will not open it for you")
    _, resolved = native_extend.parse_style(style)
    if resolved == "Natural":
        resolved = natural_style_for(curve, which)
    if resolved == "Smooth":
        raise ValueError(_SMOOTH_MESSAGE)
    end_pt, outward_tan = _end_point_and_outward_tangent(curve, which)
    pick = _pt(picked_point)
    if resolved == "Line":
        return native_extend.project_line_length(end_pt, outward_tan, pick)
    if resolved == "Arc":
        seg = _read_end_segment(curve, which)
        arc = _try(seg, "TryGetArc")
        if arc is None:
            raise ValueError(
                "Extend Type=Arc needs the end being extended to BE an arc. "
                "commands/extend.htm says an arc extension is \"tangent to the original "
                "curve\", which fixes its direction but not its radius; the reference CAD application resolves "
                "that with the Center and ToPoint sub-options, neither of which is a "
                "length. Choosing a radius here (from the end curvature, say) would be "
                "Type=Smooth wearing Type=Arc's name, so it is refused instead")
        radius, a0, a1 = _arc_geometry(arc)
        plane = getattr(arc, "Plane", None)
        normal = _pt(plane.ZAxis) if plane is not None and hasattr(plane, "ZAxis") else (0.0, 0.0, 1.0)
        return native_extend.project_arc_length(
            _pt(arc.Center), normal, end_pt, outward_tan, radius, abs(a1 - a0), pick)
    raise ValueError(f"unknown Extend type {style!r}; valid: {', '.join(STYLES)}")


def extend_curve(curve, end, length, style="Natural", tolerance=None, join="Merge"):
    """Extend `curve` at `end` ("Start" or "End") by `length`, using `style` and `join`.

    Returns a new exact curve without mutating `curve`. Raises `ValueError` for
    documented refusals (`Smooth`, `Natural` resolving to `Smooth`, `Arc` on a
    non-arc end, closed curves, non-positive lengths, unknown end/style/join, or
    an arc extension reaching/exceeding a full turn) and `NativeExtendError`
    when the required Rust library is missing or stale.
    """
    tol = default_tolerance() if tolerance is None else float(tolerance)
    end_code, which = native_extend.parse_end(end)
    style_code, _ = native_extend.parse_style(style)
    join_code, _ = native_extend.parse_join(join)
    length_f = float(length)
    closed = _is_closed(curve)

    seg = _read_end_segment(curve, which)
    whole_verts = _polyline_verts(curve)
    seg_verts = whole_verts if seg is curve else _polyline_verts(seg)
    whole_arc_obj = _try(curve, "TryGetArc")
    seg_arc_obj = whole_arc_obj if seg is curve else _try(seg, "TryGetArc")

    if seg_verts is not None:
        seg_kind = native_extend.SEG_POLYLINE
    elif seg_arc_obj is not None:
        seg_kind = native_extend.SEG_ARC
    else:
        seg_kind = native_extend.SEG_OTHER

    end_pt = end_tan = None
    if not closed and (
        join_code != native_extend.JOIN_MODE_MERGE
        or whole_verts is None
        or len(whole_verts) < 2
    ):
        end_pt, end_tan = _read_end_point_and_tangent(curve, which)

    plan = native_extend.plan(
        end_code=end_code,
        end_name=which,
        style_code=style_code,
        style_raw=style,
        join_code=join_code,
        join_raw=join,
        length=length_f,
        is_closed=closed,
        end_seg_kind=seg_kind,
        whole_polyline=whole_verts,
        end_point=end_pt,
        end_tangent=end_tan,
        whole_arc=_read_arc_params(whole_arc_obj),
        end_arc=_read_arc_params(seg_arc_obj),
    )

    action = plan["action"]
    if action == native_extend.ACTION_MERGE_LINE:
        p0, p1 = plan["points"]
        return r3.LineCurve(r3.Point3d(*p0), r3.Point3d(*p1))
    if action == native_extend.ACTION_MERGE_POLYLINE:
        return r3.PolylineCurve([r3.Point3d(*v) for v in plan["points"]])
    if action == native_extend.ACTION_EXT_LINE:
        p0, p1 = plan["points"]
        return r3.LineCurve(r3.Point3d(*p0), r3.Point3d(*p1))
    if action == native_extend.ACTION_JOIN_LINE:
        p0, p1 = plan["points"]
        ext = r3.LineCurve(r3.Point3d(*p0), r3.Point3d(*p1))
        return _joined(curve, plan["join_order"], ext, tol)
    if action == native_extend.ACTION_MERGE_ARC:
        lo, hi = plan["arc_domain"]
        keep_end = plan["keep_end"]
        keep_pt = _pt(curve.PointAtStart if keep_end == native_extend.END_START else curve.PointAtEnd)
        return _build_oriented_arc(whole_arc_obj, lo, hi, keep_pt, keep_end, tol, "widened arc")
    if action == native_extend.ACTION_EXT_ARC:
        lo, hi = plan["arc_domain"]
        keep_end = plan["keep_end"]
        arc_src = whole_arc_obj if whole_arc_obj is not None else seg_arc_obj
        anchor_crv = curve if whole_arc_obj is not None else seg
        keep_pt = _pt(anchor_crv.PointAtEnd if which == "End" else anchor_crv.PointAtStart)
        return _build_oriented_arc(arc_src, lo, hi, keep_pt, keep_end, tol, "continuation arc")
    if action == native_extend.ACTION_JOIN_ARC:
        lo, hi = plan["arc_domain"]
        keep_end = plan["keep_end"]
        arc_src = whole_arc_obj if whole_arc_obj is not None else seg_arc_obj
        anchor_crv = curve if whole_arc_obj is not None else seg
        keep_pt = _pt(anchor_crv.PointAtEnd if which == "End" else anchor_crv.PointAtStart)
        ext = _build_oriented_arc(arc_src, lo, hi, keep_pt, keep_end, tol, "continuation arc")
        return _joined(curve, plan["join_order"], ext, tol)
    raise native_extend.NativeExtendError(f"unexpected Extend plan action: {action!r}")


def _build_oriented_arc(arc_obj, lo, hi, keep_pt, keep_end, tol, what):
    arc_obj.AngleDomain = r3.Interval(lo, hi)
    out = r3.NurbsCurve.CreateFromArc(arc_obj)
    if out is None:
        raise ValueError(f"could not build the {what}")
    start_pt = _pt(out.PointAtStart)
    end_pt = _pt(out.PointAtEnd)
    if keep_end == native_extend.END_START:
        orig_pt, rev_pt, label = start_pt, end_pt, "start"
    else:
        orig_pt, rev_pt, label = end_pt, start_pt, "end"
    if native_extend.check_orient(keep_pt, orig_pt, rev_pt, tol, what, label):
        out.Reverse()
    return out


def _joined(curve, join_order, extension, tol):
    pc = r3.PolyCurve()
    first, second = (
        (curve, extension)
        if join_order == native_extend.JOIN_CURVE_THEN_EXT
        else (extension, curve)
    )
    for part in (first, second):
        if not pc.Append(part):
            raise ValueError(
                f"could not append a {type(part).__name__} to the polycurve while "
                f"joining the extension"
            )
    remove = getattr(pc, "RemoveNesting", None)
    if callable(remove):
        remove()
    gap = getattr(pc, "HasGap", None)
    if callable(gap):
        where = gap()
        if where:
            raise ValueError(
                f"the extension does not meet the curve: PolyCurve.HasGap "
                f"reports a gap at segment {where}"
            )
    elif isinstance(gap, (bool, int)):
        if gap:
            raise ValueError(
                f"the extension does not meet the curve: PolyCurve.HasGap "
                f"reports a gap ({gap})"
            )
    elif math.dist(_pt(first.PointAtEnd), _pt(second.PointAtStart)) > tol:
        raise ValueError("the extension does not meet the curve")
    return pc


def _read_end_segment(curve, which):
    count = getattr(curve, "SegmentCount", None)
    getter = getattr(curve, "SegmentCurve", None)
    if count is None or getter is None:
        return curve
    try:
        n = int(count)
    except (TypeError, ValueError):
        return curve
    if n < 1:
        return curve
    try:
        seg = getter(0 if which == "Start" else n - 1)
    except (AttributeError, IndexError, TypeError):
        return curve
    return seg if seg is not None else curve


def _segment_kind(seg):
    if _polyline_verts(seg) is not None:
        return native_extend.SEG_POLYLINE
    if _try(seg, "TryGetArc") is not None:
        return native_extend.SEG_ARC
    return native_extend.SEG_OTHER


def _read_end_point_and_tangent(curve, which):
    try:
        if which == "End":
            return _pt(curve.PointAtEnd), _pt(curve.TangentAtEnd)
        return _pt(curve.PointAtStart), _pt(curve.TangentAtStart)
    except (AttributeError, TypeError):
        return None, None


def _read_arc_params(arc):
    if arc is None:
        return None
    dom = arc.AngleDomain
    return (float(arc.Radius), float(dom.T0), float(dom.T1))


def _polyline_verts(curve):
    try:
        if isinstance(curve, r3.PolylineCurve):
            return [_pt(curve.Point(i)) for i in range(curve.PointCount)]
        if isinstance(curve, r3.LineCurve):
            return [_pt(curve.PointAtStart), _pt(curve.PointAtEnd)]
        if curve.IsPolyline():
            pl = curve.TryGetPolyline()
            if pl is not None:
                return [_pt(p) for p in pl]
    except (AttributeError, TypeError):
        return None
    return None


def _is_closed(curve):
    try:
        return bool(curve.IsClosed)
    except (AttributeError, TypeError):
        return False


def _try(curve, name):
    fn = getattr(curve, name, None)
    if fn is None:
        return None
    try:
        return fn()
    except (AttributeError, TypeError):
        return None


def _pt(p):
    if hasattr(p, "X"):
        return (float(p.X), float(p.Y), float(p.Z))
    return (float(p[0]), float(p[1]), float(p[2]))


_SMOOTH_MESSAGE = (
    "Extend Type=Smooth is not implemented yet. It is curvature-continuous "
    "(commands/extend.htm: \"Makes a smooth curve extension curvature continuous "
    "with the original curve\"), which needs an extension whose first AND second "
    "derivatives match the curve's at the join -- a fit, not a formula. Use "
    "Type=Line or Type=Arc, or extend a line/polyline/arc where Natural resolves "
    "to one of those")


def _unit(v):
    n = math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
    if n < 1e-300:
        return None
    return (v[0] / n, v[1] / n, v[2] / n)


def _end_point_and_outward_tangent(curve, which):
    """The end point, and the unit tangent pointing AWAY from the curve there."""
    if which == "End":
        p = _pt(curve.PointAtEnd)
        d = _unit(_pt(curve.TangentAtEnd))
    else:
        p = _pt(curve.PointAtStart)
        t = _unit(_pt(curve.TangentAtStart))
        d = None if t is None else (-t[0], -t[1], -t[2])
    if d is None:
        raise ValueError(f"the curve has no tangent at its {which.lower()}")
    return p, d


def _arc_geometry(arc):
    """``(radius, angle_t0, angle_t1)`` with the span checked for sanity."""
    r = float(arc.Radius)
    if not r > 0.0:
        raise ValueError(f"the arc has a non-positive radius ({r!r})")
    dom = arc.AngleDomain
    return r, float(dom.T0), float(dom.T1)
