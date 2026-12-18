"""Curve and surface offsets (pure: rhino3dm only, no bpy).

rhino3dm has no `Curve.Offset`. The whole curve Offset dispatch is Rust
(native/pure_core/src/curve_offset.rs, through `native_nearest.curve_offset`): a line, circle,
arc, polyline or line/arc polycurve is offset EXACTLY (Sharp/Chamfer/Round/Smooth corners, Trim,
Flat/Round caps); Loose offsets edit points; a free-form curve is FITTED and its measured
deviation reported. This module only converts the answer into an `OffsetResult`.
"""
try:
    from . import native_nearest
except ImportError:  # support direct-file loading outside the package
    import native_nearest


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


def _result(curve, distance, *, normal, corner, tolerance, loose, trim, cap, mode):
    flags = mode | (native_nearest.OFFSET_LOOSE if loose else 0) \
        | (native_nearest.OFFSET_TRIM if trim else 0)
    objects, warning, exact, deviation, _ = native_nearest.curve_offset(
        curve, distance, normal=normal, corner=corner, cap=cap, flags=flags,
        tolerance=tolerance)
    return OffsetResult(objects[0], exact, deviation, warning, objects)


def curve_offset(curve, distance, normal=(0.0, 0.0, 1.0), corner="Sharp",
                 tolerance=1e-3, *, loose=False, trim=True, cap="None"):
    """Offset `curve` by `distance` in the plane with the given `normal` (positive is toward
    ``normal x tangent``). A refusal is an `OffsetResult` with no curve and the reason."""
    try:
        return _result(curve, distance, normal=normal, corner=corner, tolerance=tolerance,
                       loose=loose, trim=trim, cap=cap, mode=native_nearest.OFFSET_RAW_NORMAL)
    except ValueError as e:
        return OffsetResult(None, False, 0.0, str(e))


def offset_curve(curve, distance, plane_normal=None, corner="Sharp", tolerance=1e-3,
                 *, loose=False, trim=True, cap="None"):
    """The Offset command's offset: in the curve's own plane (or `plane_normal`'s), positive
    to the left of travel, OUTWARD for a closed planar curve. Raises ValueError naming the
    reason when there is no offset."""
    return _result(curve, distance, normal=plane_normal, corner=corner, tolerance=tolerance,
                   loose=loose, trim=trim, cap=cap, mode=native_nearest.OFFSET_SIGNED)


def run(curve, distance, side, *, both_sides=False, plane_normal=None, corner="Sharp",
        tolerance=1e-3, loose=False, trim=True, cap="None"):
    """`OffsetCmd.execute` after the curve is resolved: ``(curves, result suffix)``; raises
    ValueError with the command's message when refused."""
    flags = ((native_nearest.OFFSET_LOOSE if loose else 0)
             | (native_nearest.OFFSET_TRIM if trim else 0)
             | (native_nearest.OFFSET_BOTH_SIDES if both_sides else 0))
    objects, suffix, *_ = native_nearest.curve_offset(
        curve, distance, normal=plane_normal, side=side, corner=corner, cap=cap, flags=flags,
        tolerance=tolerance)
    return objects, suffix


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
