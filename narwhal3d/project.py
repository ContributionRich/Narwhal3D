"""Project curves/points onto a plane and Pull onto surfaces (Rust-backed pure_core).

Plane projection math (`projection_transform`, `project_point`, collapse checks)
and Pull locus/ambiguity/deviation numerics run in `native/pure_core/src/project_ops.rs`
via `native_project.py` with no Python fallback. Python owns only `rhino3dm` host
object marshalling, `bridge.transform_geometry`, and `nearest` SDK calls.
"""
from __future__ import annotations

import rhino3dm as r3

try:                                  # normal import, inside the addon package
    from . import units
except ImportError:                   # supports direct file-path loading
    import units

try:                                  # nearest provides closest_point_on_surface
    from . import nearest
except ImportError:
    try:
        import nearest
    except ImportError:               # loaded by raw path, no narwhal3d on sys.path
        import os as _os
        import sys as _sys
        _sys.path.insert(0, _os.path.dirname(_os.path.abspath(__file__)))
        import nearest


def default_tolerance():
    """The document's absolute tolerance, in model units."""
    return units.document_tolerance()


# ---------------------------------------------------------------------------
# Plane projection (exact affine NURBS transform via Rust pure_core)
# ---------------------------------------------------------------------------

def projection_transform(plane, direction=None):
    """Exact affine `r3.Transform` projecting onto `plane` along `direction`."""
    origin, normal = _plane_origin_normal(plane)
    d = None if direction is None else _pt(direction)
    m = _native_project().plane_projection_matrix(origin, normal, d)
    xf = r3.Transform.Identity()
    xf.M00, xf.M01, xf.M02, xf.M03 = m[0], m[1], m[2], m[3]
    xf.M10, xf.M11, xf.M12, xf.M13 = m[4], m[5], m[6], m[7]
    xf.M20, xf.M21, xf.M22, xf.M23 = m[8], m[9], m[10], m[11]
    xf.M30, xf.M31, xf.M32, xf.M33 = m[12], m[13], m[14], m[15]
    return xf


def project_point(point, plane, direction=None):
    """Project a single 3D point onto `plane` along `direction` via Rust pure_core."""
    origin, normal = _plane_origin_normal(plane)
    d = None if direction is None else _pt(direction)
    return _native_project().project_point_to_plane(_pt(point), origin, normal, d)


def _apply_bridge_transform(geom, xf):
    try:
        from . import bridge as _bridge
    except ImportError:
        import bridge as _bridge
    return _bridge.transform_geometry(geom, xf)


def project_curve(curve, plane, direction=None, tolerance=None):
    """Project `curve` onto `plane` exactly via Rust transform + `bridge.transform_geometry`."""
    tol = default_tolerance() if tolerance is None else float(tolerance)
    xf = projection_transform(plane, direction)

    out = curve.ToNurbsCurve() if not isinstance(curve, r3.NurbsCurve) \
        else curve.Duplicate()
    if out is None:
        raise ValueError(f"cannot convert a {type(curve).__name__} to a NurbsCurve")

    bmin, bmax = _bbox_corners(out)
    out = _apply_bridge_transform(out, xf)
    amin, amax = _bbox_corners(out)
    before, after, collapsed = _native_project().check_bbox_collapse(
        bmin, bmax, amin, amax, tol
    )
    if collapsed:
        raise ValueError(
            f"the curve is perpendicular to the plane: projecting it collapses "
            f"it from a bounding-box diagonal of {before:.6g} to {after:.6g}, "
            f"within the tolerance {tol:.6g}. A point is not a curve")
    return out


# ---------------------------------------------------------------------------
# Pull -- closest-point projection onto a surface (Rust-backed)
# ---------------------------------------------------------------------------

class PullResult:
    """The fitted pull of a curve onto a surface (mirrors offset.OffsetResult)."""

    __slots__ = ("curve", "exact", "max_deviation", "warning")

    def __init__(self, curve, exact, max_deviation=0.0, warning=""):
        self.curve = curve
        self.exact = exact
        self.max_deviation = max_deviation
        self.warning = warning

    def __repr__(self):  # pragma: no cover - debugging aid
        kind = "exact" if self.exact else f"approx dev={self.max_deviation:.2e}"
        w = f" WARNING: {self.warning}" if self.warning else ""
        name = "None" if self.curve is None else type(self.curve).__name__
        return f"PullResult({name}, {kind}){w}"


def pull_point(point, surface, tolerance=None):
    """Closest point of `surface` to `point`, refusing ambiguous feet via Rust."""
    tol = default_tolerance() if tolerance is None else float(tolerance)
    p = _pt(point)
    res = nearest.closest_point_on_surface(surface, p, tol)
    amb = _native_project().pull_foot_ambiguity(
        res.distance, bool(getattr(res, "ambiguous", False))
    )
    if amb is not None:
        raise ValueError(
            f"the point {tuple(round(c, 6) for c in p)} is equidistant "
            f"({res.distance:.6g}) from surface points {amb:.4g} apart: its closest "
            f"point on the surface is ambiguous and is not resolved to one side")
    return res.point


def pull_curve(curve, surface, tolerance=None, max_refine=4, samples=128):
    """Pull `curve` onto `surface` by closest point (Rust locus/ambiguity/deviation)."""
    tol = default_tolerance() if tolerance is None else float(tolerance)
    d = curve.Domain
    np_mod = _native_project()
    n_samples = int(samples)
    params = np_mod.pull_sample_params(d.T0, d.T1, n_samples)
    pulled = []
    distances = []
    amb_flags = []
    for t in params:
        src = curve.PointAt(t)
        res = nearest.closest_point_on_surface(surface, (src.X, src.Y, src.Z), tol)
        pulled.append(res.point)
        distances.append(res.distance)
        amb_flags.append(bool(getattr(res, "ambiguous", False)))

    amb = np_mod.pull_analyze_locus(params, distances, amb_flags)
    if amb is not None:
        _idx, t_amb, sep = amb
        return PullResult(
            None, False, 0.0,
            f"the pull is ambiguous: the curve point at t={t_amb:.4g} is "
            f"equidistant from surface points {sep:.4g} apart; refused rather "
            f"than resolved to one arbitrary side")

    best = None
    count = 8
    while True:
        count = min(count, n_samples)
        stride = n_samples // count
        feet = [pulled[j * stride] for j in range(count + 1)]
        degree = 3 if len(feet) > 3 else 1
        fit = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(*p) for p in feet], degree)
        if fit is None:
            fit = _polyline_curve(feet)
        devs = [nearest.closest_point_on_curve(fit, q).distance for q in pulled]
        dev, within_tol = np_mod.pull_evaluate_deviations(devs, tol)
        best = (fit, dev)
        if within_tol:
            return PullResult(fit, False, dev, "")
        if count >= n_samples:
            break
        count *= 2
    fit, dev = best
    return PullResult(fit, False, dev,
                      f"pull approximated to {dev:.3e} > tolerance {tol}")


# ---------------------------------------------------------------------------
# Host SDK marshalling helpers
# ---------------------------------------------------------------------------

def _plane_origin_normal(plane):
    """Extract `(origin, normal)` from a CPlane, `r3.Plane`, or 2-sequence."""
    origin = getattr(plane, "origin", None)
    if origin is not None:
        normal = getattr(plane, "normal", None) or getattr(plane, "zaxis", None)
        if callable(normal):
            normal = normal()
        return _pt(origin), _pt(normal)

    origin = getattr(plane, "Origin", None)
    if origin is not None:
        normal = getattr(plane, "Normal", None)
        if normal is None:
            normal = getattr(plane, "ZAxis", None)
        return _pt(origin), _pt(normal)

    try:
        o, n = plane
    except Exception as exc:  # noqa: BLE001
        raise ValueError(
            f"cannot read a plane from {type(plane).__name__}; pass a CPlane, an "
            f"r3.Plane, or an (origin, normal) pair") from exc
    return _pt(o), _pt(n)


def _bbox_corners(curve):
    bb = curve.GetBoundingBox()
    return (bb.Min.X, bb.Min.Y, bb.Min.Z), (bb.Max.X, bb.Max.Y, bb.Max.Z)


def _pt(p):
    if hasattr(p, "X"):
        return (p.X, p.Y, p.Z)
    return (float(p[0]), float(p[1]), float(p[2]))


def _polyline_curve(pts):
    return r3.PolylineCurve([r3.Point3d(*p) for p in pts])


# ---------------------------------------------------------------------------
# Loose surface projection (Rust-backed exact NURBS ray projection)
# ---------------------------------------------------------------------------

class LooseProjectResult:
    """Result of `Project` `Loose=Yes` onto a target exact surface.

    Reference wording: "Projects edit points toward the specified direction
    onto the surface." OURS: projects NURBS control points along the projection
    direction onto the exact NURBS target surface (honouring face trims and
    nearest-hit face selection across multi-face Breps).

    * ``curve``         -- the projected `NurbsCurve` with the same degree,
      knots, and weights as the input and its control points projected onto
      the target surface along the projection direction.
    * ``exact``         -- False for curved surface Loose projection (control
      points lie on the surface, interior points may deviate).
    * ``max_deviation`` -- measured worst Euclidean distance from the resulting
      curve to the target surface, computed in Rust `project_ops`.
    * ``warning``       -- human-readable approximation note with deviation.
    """

    __slots__ = ("curve", "exact", "max_deviation", "warning")

    def __init__(self, curve, exact, max_deviation=0.0, warning=""):
        self.curve = curve
        self.exact = exact
        self.max_deviation = max_deviation
        self.warning = warning


def _native_project():
    try:
        from . import native_project
    except ImportError:
        import native_project
    return native_project


def _nurbs_curve_arrays(nc):
    """Extract `(degree, knots, cvs_xyzw)` from an `r3.NurbsCurve`."""
    deg = int(nc.Degree)
    knots = [float(nc.Knots[k]) for k in range(len(nc.Knots))]
    cvs = []
    for k in range(len(nc.Points)):
        p = nc.Points[k]
        w = float(p.W)
        if w <= 0.0:
            raise ValueError("Project: trim edge curve has non-positive weight")
        cvs.extend((float(p.X) / w, float(p.Y) / w, float(p.Z) / w, w))
    return deg, knots, cvs


def _extract_face_trim_loops(brep, face):
    """Extract exact NURBS 3D trim loops `[(is_outer, edges), ...]` for a BrepFace.

    Each edge is `(degree, knots, cvs_xyzw, is_reversed)`, passed verbatim to
    Rust `project_ops` for exact adaptive trim classification. Returns ``None``
    when the face has no `Loops` attribute or is an untrimmed single-loop
    periodic surface (detected by duplicate seam `EdgeIndex` within the lone
    loop).
    """
    floops = getattr(face, "Loops", None)
    if floops is None or len(floops) == 0:
        return None
    edges = getattr(brep, "Edges", None)
    if edges is None:
        return None
    outer_enum = getattr(getattr(r3, "BrepLoopType", None), "Outer", None)
    loops = []
    for li in range(len(floops)):
        lp = floops[li]
        trims = getattr(lp, "Trims", None)
        if trims is None or len(trims) == 0:
            continue
        edge_indices = []
        for ti in range(len(trims)):
            ei = getattr(trims[ti], "EdgeIndex", -1)
            if ei >= 0:
                edge_indices.append(ei)
        # Single loop with a repeated seam EdgeIndex is an untrimmed periodic face.
        if len(floops) == 1 and len(edge_indices) != len(set(edge_indices)):
            return None
        loop_edges = []
        for ti in range(len(trims)):
            tr = trims[ti]
            ei = getattr(tr, "EdgeIndex", -1)
            if ei < 0:
                continue
            nc = edges[ei].ToNurbsCurve()
            if nc is None:
                continue
            deg, knots, cvs = _nurbs_curve_arrays(nc)
            loop_edges.append((deg, knots, cvs, bool(getattr(tr, "IsReversed", False))))
        if not loop_edges:
            continue
        if outer_enum is not None and hasattr(lp, "LoopType"):
            is_outer = lp.LoopType == outer_enum
        else:
            is_outer = bool(getattr(lp, "IsOuter", li == 0))
        loops.append((is_outer, loop_edges))
    return loops or None


def _extract_exact_target_faces(target, target_name="target"):
    """Extract `(r3.NurbsSurface, trim_loops)` pairs from `target`, refusing proxies.

    OURS: Refuses meshes, Breps tagged `triangulated` or `MESH_DERIVED`, and
    tessellated display proxies rather than projecting onto facetted geometry.
    """
    if isinstance(target, r3.Mesh):
        raise ValueError(
            f"Project: Loose target {target_name!r} is a mesh; exact surface "
            "projection refuses tessellated geometry"
        )
    if __package__:
        from . import kernel as _k
    else:
        import kernel as _k

    if _k.representation_of(target) == _k.MESH_DERIVED:
        raise ValueError(
            f"Project: Loose target {target_name!r} is a triangulated proxy "
            "and cannot be used for exact surface projection"
        )
    try:
        doc_form = target.GetUserString(_k.DOCUMENT_FORM_KEY)
    except AttributeError:
        doc_form = None
    if doc_form == "triangulated":
        raise ValueError(
            f"Project: Loose target {target_name!r} is a triangulated proxy "
            "and cannot be used for exact surface projection"
        )

    if isinstance(target, r3.NurbsSurface):
        return [(target, None)]
    if isinstance(target, r3.Surface):
        ns = target.ToNurbsSurface()
        if ns is None:
            raise ValueError(
                f"Project: could not convert target surface {target_name!r} to NURBS"
            )
        return [(ns, None)]
    if isinstance(target, (r3.Brep, r3.Extrusion)):
        brep = target if isinstance(target, r3.Brep) else target.ToBrep(False)
        if brep is None or len(brep.Faces) == 0:
            raise ValueError(
                f"Project: Loose target {target_name!r} has no surface faces"
            )
        if _k.looks_tessellated(brep):
            raise ValueError(
                f"Project: Loose target {target_name!r} measures as a triangulated "
                "proxy and is refused for exact surface projection"
            )
        is_single_untrimmed = len(brep.Faces) == 1 and bool(getattr(brep, "IsSurface", False))
        faces = []
        for i in range(len(brep.Faces)):
            face = brep.Faces[i]
            ns = face.ToNurbsSurface()
            if ns is None:
                raise ValueError(
                    f"Project: face {i} of {target_name!r} could not convert to NURBS"
                )
            trim_loops = None if is_single_untrimmed else _extract_face_trim_loops(brep, face)
            faces.append((ns, trim_loops))
        return faces
    raise ValueError(
        f"Project: Loose target {target_name!r} is not a surface "
        f"(got {type(target).__name__})"
    )


def _extract_exact_nurbs_surfaces(target, target_name="target"):
    """Extract exact `r3.NurbsSurface` face(s) from `target`, refusing proxies."""
    return [ns for ns, _loops in _extract_exact_target_faces(target, target_name=target_name)]


def _nurbs_surface_arrays(srf):
    """Extract `(degree_u, degree_v, cv_u, cv_v, knots_u, knots_v, cvs_xyzw)`."""
    degree_u = int(srf.OrderU) - 1
    degree_v = int(srf.OrderV) - 1
    cv_u = int(srf.Points.CountU)
    cv_v = int(srf.Points.CountV)
    knots_u = [float(srf.KnotsU[i]) for i in range(len(srf.KnotsU))]
    knots_v = [float(srf.KnotsV[i]) for i in range(len(srf.KnotsV))]
    cvs = []
    for i in range(cv_u):
        for j in range(cv_v):
            p = srf.Points[i, j]
            w = float(p.W)
            if w <= 0.0:
                raise ValueError("Project: target NURBS surface has non-positive weight")
            cvs.extend((float(p.X) / w, float(p.Y) / w, float(p.Z) / w, w))
    return degree_u, degree_v, cv_u, cv_v, knots_u, knots_v, cvs


def project_point_loose(point, target, direction, tolerance=None, target_name="target"):
    """Project a single 3D point onto an exact target surface along `direction` via Rust.

    Honours exact NURBS face trims and selects the nearest valid hit across all
    faces of a multi-face Brep in a single Rust batch call.
    """
    tol = default_tolerance() if tolerance is None else float(tolerance)
    faces = _extract_exact_target_faces(target, target_name=target_name)
    p = _pt(point)
    d = _pt(direction)
    np_mod = _native_project()
    faces_data = [(*_nurbs_surface_arrays(srf), trim_loops) for srf, trim_loops in faces]
    st, hit, _fidx = np_mod.project_points_onto_brep_faces(faces_data, [p], d, tol)[0]
    if st == np_mod.TRIM_STATUS_HIT and hit is not None:
        return hit
    if st == np_mod.TRIM_STATUS_OUTSIDE_TRIM:
        raise ValueError(
            f"Project Loose: point fell outside target face trim of {target_name!r}"
        )
    raise ValueError(
        f"Project Loose: point missed target surface {target_name!r}"
    )


def project_curve_loose(curve, target, direction, tolerance=None, target_name="target"):
    """Project `curve` onto an exact target surface along `direction` (Loose mode).

    Reference wording: "Projects edit points toward the specified direction
    onto the surface." OURS: projects NURBS control points via a single Rust
    `native_project.project_points_onto_brep_faces` call across all faces of
    `target`, honouring exact NURBS face trims and selecting the nearest valid
    hit along `direction` per control point, then measures the true Euclidean
    `max_deviation` of the resulting curve. Refuses meshes, triangulated
    proxies, missed rays, out-of-trim hits, and collapsed curves without
    fallback.
    """
    tol = default_tolerance() if tolerance is None else float(tolerance)
    faces = _extract_exact_target_faces(target, target_name=target_name)
    out = curve.ToNurbsCurve() if not isinstance(curve, r3.NurbsCurve) else curve.Duplicate()
    if out is None:
        raise ValueError(f"cannot convert a {type(curve).__name__} to a NurbsCurve")

    bmin, bmax = _bbox_corners(out)
    n_pts = len(out.Points)
    orig_pts = []
    weights = []
    for i in range(n_pts):
        p = out.Points[i]
        w = float(p.W)
        if w <= 0.0:
            raise ValueError("Project: curve has non-positive control-point weight")
        orig_pts.append((float(p.X) / w, float(p.Y) / w, float(p.Z) / w))
        weights.append(w)

    d = _pt(direction)
    np_mod = _native_project()

    face_srf_args = [_nurbs_surface_arrays(srf) for srf, _loops in faces]
    faces_data = [
        (*srf_args, trim_loops)
        for (_srf, trim_loops), srf_args in zip(faces, face_srf_args)
    ]
    results = np_mod.project_points_onto_brep_faces(faces_data, orig_pts, d, tol)

    best_hits = []
    best_face_idx = []
    for i, (st, hit, f_idx) in enumerate(results):
        if st == np_mod.TRIM_STATUS_HIT and hit is not None:
            best_hits.append(hit)
            best_face_idx.append(f_idx)
        elif st == np_mod.TRIM_STATUS_OUTSIDE_TRIM:
            raise ValueError(
                f"Project Loose: control point {i} fell outside target face trim "
                f"of {target_name!r} (Loose projects NURBS control points)"
            )
        else:
            raise ValueError(
                f"Project Loose: control point {i} missed target surface {target_name!r} "
                "along the projection direction (Loose projects NURBS control points)"
            )

    curve_cvs_unweighted = []
    for i, (qx, qy, qz) in enumerate(best_hits):
        w = weights[i]
        out.Points[i] = r3.Point4d(qx * w, qy * w, qz * w, w)
        curve_cvs_unweighted.extend((qx, qy, qz, w))

    amin, amax = _bbox_corners(out)
    before, after, collapsed = np_mod.check_bbox_collapse(bmin, bmax, amin, amax, tol)
    if collapsed:
        raise ValueError(
            f"Project: Loose projection collapsed the curve from diagonal "
            f"{before:.6g} to {after:.6g}, within tolerance {tol:.6g}"
        )

    curve_knots = [float(out.Knots[i]) for i in range(len(out.Knots))]
    hit_faces = sorted(set(best_face_idx))
    max_dev = min(
        np_mod.measure_loose_deviation(
            int(out.Degree),
            curve_knots,
            curve_cvs_unweighted,
            *face_srf_args[fi],
            d,
            65,
        )
        for fi in hit_faces
    )
    warning = f"approximate: Loose control-point projection (max deviation {max_dev:.3e})"
    return LooseProjectResult(out, False, max_dev, warning)
