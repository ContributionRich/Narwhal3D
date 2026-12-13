"""Sweep1 (a section along one rail) and Pipe (a round tube along a curve).

MEASURED (commands/sweep1.htm): a frame is built at stations along the rail and the
cross-section is oriented into each frame; the surface passes through the swept
sections. Two frame styles are worth having and are built here:

* **Freeform** (the reference CAD application's default) -- "the cross-section rotates to maintain its angle
  to the rail throughout the sweep": a rotation-minimising frame (double-reflection
  RMF, Wang et al.), i.e. parallel transport with no artificial twist.
* **Roadlike** -- a fixed up-axis. The help's exact construction: ``x = tangent x up``,
  ``y = x x tangent``, ``z = tangent``. For a planar rail the default up is the rail
  plane normal; for a non-planar rail it is world Z (MEASURED, sweep1.htm).

Any other style raises with its own name.

Stations are evenly spaced by arc length and framed in Rust (`native_sweep_frames`),
and the surface is built by lofting the swept sections through `bridge.loft_brep`.
"""
import math

try:
    import rhino3dm as r3
except ImportError:  # pragma: no cover
    r3 = None

SWEEP_MAX_STATIONS = 96          # never flood the loft, however curved the rail
SWEEP_STATION_ANGLE_DEG = 5.0    # approximately one station per 5° of rail turning


def _native_sweep_options():
    try:
        from . import native_sweep_options
    except ImportError:
        import os
        import sys
        # APPENDED, never inserted first: this directory holds `select.py`, and ahead of the
        # stdlib it shadows `select` -- MEASURED, `subprocess` then fails to import and the
        # supervised kernel worker cannot start.
        sys.path.append(os.path.dirname(os.path.abspath(__file__)))
        import native_sweep_options
    return native_sweep_options


def _sweep_frames():
    try:
        from . import native_sweep_frames
    except ImportError:
        import os
        import sys
        sys.path.append(os.path.dirname(os.path.abspath(__file__)))
        import native_sweep_frames
    return native_sweep_frames


class ExactSweepRefused(ValueError):
    """A sweep whose EXACT route applies but could not run, refused by name.

    There is deliberately no fallback behind this. The sampled skin (`loft_brep` through
    rail stations) used to stand in silently when the kernel failed -- MEASURED, with the
    supervised worker unable to start, a closed-rail sweep came back as ONE invalid face
    recorded as an exact master. A ValueError, so a sweep command reports it and adds
    nothing to the document.
    """

    def __init__(self, operation, reason):
        self.reason = str(reason)
        super().__init__(f"{operation}: exact sweep refused: {self.reason}; nothing was "
                         f"built (no sampled substitute)")


def _bridge():
    try:
        from . import bridge
    except ImportError:
        import os
        import sys
        sys.path.append(os.path.dirname(os.path.abspath(__file__)))
        import bridge
    return bridge


# --- small vector helpers (tuples) ------------------------------------------
def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _add(a, b):
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def _scale(a, s):
    return (a[0] * s, a[1] * s, a[2] * s)


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0])


def _norm(a):
    return math.sqrt(_dot(a, a))


def _unit(a):
    n = _norm(a)
    if n < 1e-15:
        return None
    return (a[0] / n, a[1] / n, a[2] / n)


def _tan(rail, t):
    v = rail.TangentAt(t)
    return _unit((v.X, v.Y, v.Z))


def _pt(rail, t):
    p = rail.PointAt(t)
    return (p.X, p.Y, p.Z)


def _any_perp(z):
    """A unit vector perpendicular to `z`, chosen from the world axis least aligned
    with it (so the cross product never degenerates)."""
    ax = min(((abs(z[0]), (1.0, 0.0, 0.0)), (abs(z[1]), (0.0, 1.0, 0.0)),
              (abs(z[2]), (0.0, 0.0, 1.0))), key=lambda kv: kv[0])[1]
    return _unit(_cross(z, ax))


def _station_params(rail, n):
    """Station parameters evenly spaced by normalised arc length, via Rust."""
    return _sweep_frames().rail_stations(rail, stations=n)[0]


def _frame_plane(frame):
    o, x, y, _z = frame
    return r3.Plane(r3.Point3d(*o), r3.Vector3d(*x), r3.Vector3d(*y))


def sweep1_sections(rail, section, style="Freeform", up=None, stations=None, *,
                    closed=False, start_point=None, end_point=None,
                    refit_tolerance=0.0):
    """The cross-section curve oriented into the Rust-computed frame at each station.

    Returns a list of NurbsCurve copies of `section`, one per station, each rigidly
    moved from the rail-start frame into that station's frame (with optional
    `RefitRail` rail refitting). Unimplemented options (`closed=True`, `start_point`,
    `end_point`) are refused by name in Rust (`native_sweep_options`).
    """
    st = str(style).lower()
    if st not in ("freeform", "roadlike"):
        raise ValueError(
            f"sweep frame style '{style}' not implemented; only 'Freeform' "
            f"(rotation-minimising) and 'Roadlike' (fixed up-axis) are built")
    plan = _native_sweep_options().validate_sweep_options(
        rail_count=1,
        section_count=0 if section is None else 1,
        closed_sweep=closed,
        has_start_point=start_point is not None,
        has_end_point=end_point is not None,
        maintain_height=False,
        refit_tolerance=refit_tolerance,
    )
    b = _bridge()
    if plan.refit_enabled:
        rail = b.refit_rail_curve(rail, plan.refit_tolerance)
    _params, frames = _sweep_frames().sweep1_frames(
        rail, style=style, up=up, stations=stations)
    base = section if isinstance(section, r3.NurbsCurve) else section.ToNurbsCurve()
    plane0 = _frame_plane(frames[0])
    out = []
    for fr in frames:
        xf = r3.Transform.PlaneToPlane(plane0, _frame_plane(fr))
        out.append(b.transform_geometry(base.Duplicate(), xf))
    return out


def sweep1(rail, section, style="Freeform", up=None, stations=None, *,
           closed=False, start_point=None, end_point=None,
           refit_tolerance=0.0):
    """Sweep `section` along `rail`. Returns a Brep.

    The section is oriented into the frame at each station (`sweep1_sections`) and the
    swept sections are SKINNED -- interpolated across, so the surface passes through every
    station AND is smooth (degree 3) along the rail.

    Options validated in Rust (`native_sweep_options`):
    * `refit_tolerance > 0`: refits the rail to a smooth cubic NURBS within tolerance.
    * `closed=True`, `start_point`, `end_point`: refused by name as not implemented yet.

    A CLOSED rail yields a geometrically closed surface automatically: its first and last
    stations coincide, so the first and last sections do too (use `Roadlike` with a
    fixed up for a clean seam -- a rotation-minimising frame has holonomy around a loop
    and would meet itself twisted). Raises ValueError for an unbuilt style or
    invalid/unsupported option, and `ExactSweepRefused` when the exact route applies but
    cannot run.
    """
    st = str(style).lower()
    if st not in ("freeform", "roadlike"):
        sweep1_sections(rail, section, style=style, up=up, stations=2)   # raises by name
    plan = _native_sweep_options().validate_sweep_options(
        rail_count=1,
        section_count=0 if section is None else 1,
        closed_sweep=closed,
        has_start_point=start_point is not None,
        has_end_point=end_point is not None,
        maintain_height=False,
        refit_tolerance=refit_tolerance,
    )
    # EXACT FIRST. OCCT's MakePipeShell sweeps the section itself: a circle along a quarter
    # arc is ONE TORUS face, exact to 3.8e-15, where the skinned sweep below missed the
    # ideal torus by 1.7e-5. It carries a `sweep1` recipe, so it booleans and survives
    # save/reload. An explicit `stations` asks for the sampled construction.
    #
    # When `RefitRail` is enabled (`plan.refit_enabled`), refit the rail first and still
    # run the exact `_sweep1_occt` route along the refit rail wherever the exact route
    # applies -- never downgrade an exact sweep to a sampled skin.
    active_rail = (_bridge().refit_rail_curve(rail, plan.refit_tolerance)
                   if plan.refit_enabled else rail)
    if stations is None:
        exact = _sweep1_occt(active_rail, section, st, up)
        if exact is not None:
            return exact
    sections = sweep1_sections(
        active_rail, section, style=style, up=up, stations=stations,
    )
    return _bridge().loft_brep(sections, style="Smooth", align=False)


def _sweep1_occt(rail, section, style, up):
    """The OCCT sweep; None ONLY when the exact route does not apply (a non-planar rail, or
    a Roadlike up that is not the rail-plane normal), which keeps the documented sampled
    construction. Where it applies, any failure raises `ExactSweepRefused`.
    Freeform = corrected Frenet (rotation-minimising); Roadlike = a constant binormal, which
    IS sweep1.htm's construction (x = tangent x up, y = x x tangent: y is `up` projected
    perpendicular to the tangent, OCCT's binormal)."""
    b = _bridge()
    # ONLY A PLANAR RAIL. On a planar rail OCCT's frames coincide with the sampled frames
    # to the sweep tolerance (6.7e-8), because the binormal is the constant plane normal.
    try:
        planar = bool(rail.IsPlanar())
    except Exception:  # noqa: BLE001
        planar = False
    if not planar:
        return None
    _, normal = _sweep_frames().rail_stations(rail)
    if normal is None:
        return None
    binormal = None
    if style == "roadlike":
        axis = normal if up is None else _unit((up[0], up[1], up[2]))
        if axis is None or abs(abs(_dot(axis, normal)) - 1.0) > 1e-9:
            return None              # an up that is not the plane normal: OCCT differs
        binormal = list(normal)
    occt = b._occt()
    if occt is None:
        b._decline("sweep1: the OCCT kernel is unavailable")
        raise ExactSweepRefused("sweep1", "the OCCT kernel is unavailable")
    rail_r, sec_r = b.curve_recipe(rail), b.curve_recipe(section)
    if rail_r is None or sec_r is None:
        which = "rail" if rail_r is None else "cross-section"
        b._decline(f"sweep1: the {which} could not be serialized for the kernel")
        raise ExactSweepRefused("sweep1", f"the {which} could not be serialized for the kernel")
    recipe = {"kind": "sweep1", "rail": rail_r, "section": sec_r, "binormal": binormal}
    try:
        return b.occt_backed(occt.from_recipe(recipe), recipe)
    except Exception as e:  # noqa: BLE001
        reason = f"{type(e).__name__}: {e}"
        b._decline(f"sweep1: {reason}")
        raise ExactSweepRefused("sweep1", reason) from e


# ---------------------------------------------------------------------------
# Pipe -- a round tube along a curve. Sweep1 with a circular section and a cap.
# ---------------------------------------------------------------------------

def _perp_circle(rail, radius):
    """A circle of `radius` centred on the rail's START, in the plane PERPENDICULAR
    to the rail there. A circle is rotationally symmetric, so any perpendicular plane
    gives the same pipe; the sweep then keeps it perpendicular along the rail."""
    if radius <= 0:
        raise ValueError(f"pipe radius must be positive (got {radius})")
    t0 = rail.Domain.T0
    z = _tan(rail, t0)
    if z is None:
        raise ValueError("pipe: the rail has no tangent at its start")
    o = _pt(rail, t0)
    x = _any_perp(z)
    y = _unit(_cross(z, x))
    base = r3.Circle(float(radius)).ToNurbsCurve()           # XY plane, centre origin
    xy = r3.Plane(r3.Point3d(0, 0, 0), r3.Vector3d(1, 0, 0), r3.Vector3d(0, 1, 0))
    target = r3.Plane(r3.Point3d(*o), r3.Vector3d(*x), r3.Vector3d(*y))
    base.Transform(r3.Transform.PlaneToPlane(xy, target))
    return base


def pipe_sections(rail, radius, style="Freeform", up=None, stations=None):
    """The circular sections of a pipe along `rail` (the frame half; `pipe` lofts
    and caps them). Parallels :func:`sweep1_sections`."""
    return sweep1_sections(rail, _perp_circle(rail, radius), style=style, up=up,
                           stations=stations)


def pipe(rail, radius, cap="None", style="Freeform", up=None, stations=None):
    """A round tube of `radius` along `rail` -- Sweep1 with a circular section.

    `cap` (MEASURED, pipe.htm): ``None`` leaves the ends open; ``Flat`` closes each
    planar end into a solid via `bridge.cap_planar_holes` (needs bpy); ``Round``
    (a hemispherical cap) is NOT implemented and raises by name. A `Flat`-capped pipe
    is a closed solid (`IsSolid == True`); `None` is not. Radius is constant (a
    tapered start/end radius is a separate the reference CAD application option, not built here).
    """
    cp = str(cap).lower()
    if up is None and stations is None and str(style).lower() == "freeform":
        if cp in ("none", "flat"):
            b = _bridge()
            analytic = b.pipe_occt(rail, radius, cap=(cp == "flat"))
            if analytic is not None:
                return analytic
            raise ExactSweepRefused("pipe", "the OCCT kernel is unavailable"
                                    if b._occt() is None
                                    else b.last_occt_decline() or "the kernel declined")
    brep = sweep1(rail, _perp_circle(rail, radius), style=style, up=up,
                  stations=stations)
    if cp == "none":
        return brep
    if cp == "flat":
        return _bridge().cap_planar_holes(brep).brep
    if cp == "round":
        raise ValueError(
            "pipe Cap=Round (hemispherical) not implemented; only 'None' and 'Flat' "
            "are built")
    raise ValueError(f"pipe cap '{cap}' unknown; use 'None', 'Flat' or 'Round'")


# ---------------------------------------------------------------------------
# Sweep2 -- a section along two rails. The two-rail correspondence problem.
# ---------------------------------------------------------------------------

def sweep2_sections(rail_a, rail_b, section, stations=None, *,
                    maintain_height=False, closed=False, start_point=None,
                    end_point=None, refit_tolerance=0.0):
    """The cross-section scaled+oriented via Rust frames to span the two rails.

    * Default (`maintain_height=False`): uniform similarity scale (width and height).
    * `maintain_height=True`: width-only scale along the rail-to-rail span axis,
      preserving the cross-section's height.
    * `refit_tolerance > 0`: refits both rails to cubic NURBS within tolerance.
    * `closed=True`, `start_point`, `end_point`: refused by name as not implemented yet.
    """
    plan = _native_sweep_options().validate_sweep_options(
        rail_count=2,
        section_count=0 if section is None else 1,
        closed_sweep=closed,
        has_start_point=start_point is not None,
        has_end_point=end_point is not None,
        maintain_height=maintain_height,
        refit_tolerance=refit_tolerance,
    )
    b = _bridge()
    if plan.refit_enabled:
        rail_a = b.refit_rail_curve(rail_a, plan.refit_tolerance)
        rail_b = b.refit_rail_curve(rail_b, plan.refit_tolerance)

    base = section if isinstance(section, r3.NurbsCurve) else section.ToNurbsCurve()
    p0 = base.PointAtStart
    p1 = base.PointAtEnd
    P0 = (p0.X, p0.Y, p0.Z)
    P1 = (p1.X, p1.Y, p1.Z)
    base_frame, frames, scales = _sweep_frames().sweep2_frames(
        rail_a, rail_b, P0, P1, stations=stations)
    plane0 = _frame_plane(base_frame)
    anchor = r3.Point3d(*P0)
    out = []
    for fr, sx in zip(frames, scales):
        sc = (r3.Transform.Scale(plane0, sx, 1.0, 1.0)
              if plan.maintain_height
              else r3.Transform.Scale(anchor, sx))
        xf = r3.Transform.Multiply(
            r3.Transform.PlaneToPlane(plane0, _frame_plane(fr)), sc)
        out.append(b.transform_geometry(base.Duplicate(), xf))
    return out


def sweep2(rail_a, rail_b, section, stations=None, maintain_height=False,
           closed=False, *, start_point=None, end_point=None,
           refit_tolerance=0.0):
    """Sweep `section` along TWO rails. Returns a Brep.

    The section's START follows `rail_a` and its END follows `rail_b`; both rails are
    stationed by NORMALISED ARC LENGTH so they stay in correspondence.

    Options validated in Rust (`native_sweep_options`):
    * `maintain_height=True`: scale width only along the rail-to-rail span, keeping
      section height unchanged.
    * `refit_tolerance > 0`: refits both rails to cubic NURBS within tolerance.
    * `closed=True`, `start_point`, `end_point`: refused by name as not implemented yet.
    """
    sections = sweep2_sections(
        rail_a, rail_b, section, stations=stations,
        maintain_height=maintain_height, closed=closed,
        start_point=start_point, end_point=end_point,
        refit_tolerance=refit_tolerance,
    )
    # SKINNED, not ruled: lofting 'Straight' made a sweep along curved rails a fan of flat
    # strips. `loft_brep` records the result's own faces as its recipe (`brep_data`), so a
    # Sweep2 now has an OCCT master and booleans exactly. OCCT has no two-rail sweep that
    # SCALES the section to span the rails (MakePipeShell's auxiliary spine only orients),
    # so the geometry stays this construction.
    return _bridge().loft_brep(sections, style="Smooth", align=False)
