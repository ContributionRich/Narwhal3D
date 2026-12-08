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

Stations are evenly spaced by arc length through `arclength.parameter_at_length`, and
the surface is built by lofting the swept sections through `bridge.loft_brep`, which
now takes N sections) with the STRAIGHT style so the surface passes through EVERY
section. Between stations the surface is linear -- a sectioned/ruled approximation of
the smooth sweep that converges as the station count rises; the section count is sized
from the rail's turning so a curved rail reads smooth.
"""
import math

try:
    import rhino3dm as r3
except ImportError:  # pragma: no cover
    r3 = None

SWEEP_MAX_STATIONS = 96          # never flood the loft, however curved the rail
SWEEP_STATION_ANGLE_DEG = 5.0    # approximately one station per 5° of rail turning
# OURS: tiny positive scale floor at Point apexes keeps NURBS transforms invertible
# while converging to the exact apex vertex within 1e-6 of section size.
_APEX_SCALE_FLOOR = 1e-6


def _native_sweep_options():
    try:
        from . import native_sweep_options
    except ImportError:
        import os
        import sys
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import native_sweep_options
    return native_sweep_options


def _is_closed_rail(rail):
    return bool(getattr(rail, "IsClosed", False))


def _close_freeform_holonomy(frames):
    """OURS: distribute RMF holonomy twist smoothly around a closed rail loop so
    the closing frame aligns with frame 0 without a seam kink."""
    if len(frames) < 3:
        return frames
    x0, y0, z0 = frames[0][1], frames[0][2], frames[0][3]
    x_end = frames[-1][1]
    cos_a = max(-1.0, min(1.0, _dot(x0, x_end)))
    sin_a = _dot(y0, x_end)
    theta = math.atan2(sin_a, cos_a)
    if abs(theta) < 1e-12:
        return frames
    n = len(frames)
    closed = [frames[0]]
    for i in range(1, n):
        ang = -theta * i / (n - 1)
        ca, sa = math.cos(ang), math.sin(ang)
        o, xi, yi, zi = frames[i]
        rx = _unit(_add(_scale(xi, ca), _scale(yi, sa))) or xi
        ry = _unit(_cross(zi, rx)) or yi
        closed.append((o, rx, ry, zi))
    return closed


def _arclength():
    try:
        from . import arclength
    except ImportError:
        import os
        import sys
        # APPENDED, never inserted first: this directory holds `select.py`, and ahead of the
        # stdlib it shadows `select` -- MEASURED, `subprocess` then fails to import and the
        # supervised kernel worker cannot start.
        sys.path.append(os.path.dirname(os.path.abspath(__file__)))
        import arclength
    return arclength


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
        sys.path.append(os.path.dirname(os.path.abspath(__file__)))   # see `_arclength`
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


def _rail_up(rail, params):
    """The default Roadlike up-axis: the rail's plane normal if it is planar, else
    world Z (MEASURED, sweep1.htm)."""
    pts = [_pt(rail, t) for t in params]
    # Newell normal of the sampled polygon.
    nx = ny = nz = 0.0
    n = len(pts)
    for i in range(n):
        x0, y0, z0 = pts[i]
        x1, y1, z1 = pts[(i + 1) % n]
        nx += (y0 - y1) * (z0 + z1)
        ny += (z0 - z1) * (x0 + x1)
        nz += (x0 - x1) * (y0 + y1)
    up = _unit((nx, ny, nz))
    return up if up is not None else (0.0, 0.0, 1.0)


def _default_stations(rail, params_probe=64):
    """Station count sized from the rail's TURNING: a straight rail needs 2, a curved
    one about one station per SWEEP_STATION_ANGLE_DEG of total turning."""
    try:
        if rail.IsLinear(1e-9):
            return 2
    except Exception:  # noqa: BLE001
        pass
    d = rail.Domain
    prev = None
    turning = 0.0
    for i in range(params_probe + 1):
        t = d.T0 + (d.T1 - d.T0) * i / params_probe
        z = _tan(rail, t)
        if z is None:
            continue
        if prev is not None:
            c = max(-1.0, min(1.0, _dot(prev, z)))
            turning += math.degrees(math.acos(c))
        prev = z
    n = int(math.ceil(turning / SWEEP_STATION_ANGLE_DEG)) + 1
    return max(2, min(SWEEP_MAX_STATIONS, n))


def _station_params(rail, n):
    al = _arclength()
    total = al.length_of(rail)
    d = rail.Domain
    out = []
    for i in range(n):
        s = total * i / (n - 1)
        if i == 0:
            out.append(d.T0)
        elif i == n - 1:
            out.append(d.T1)
        else:
            out.append(al.parameter_at_length(rail, s))
    return out


def _roadlike_frames(rail, params, up):
    frames = []
    for t in params:
        z = _tan(rail, t)
        if z is None:
            raise ValueError(f"sweep: the rail has no tangent at t={t:.4f}")
        x = _unit(_cross(z, up))
        if x is None:
            raise ValueError(
                "sweep (Roadlike): the rail tangent is parallel to the up axis, so "
                "the frame is under-defined -- choose a different up axis")
        y = _unit(_cross(x, z))
        frames.append((_pt(rail, t), x, y, z))
    return frames


def _freeform_frames(rail, params):
    """Rotation-minimising frames by the double-reflection method (Wang et al.)."""
    z0 = _tan(rail, params[0])
    if z0 is None:
        raise ValueError("sweep: the rail has no tangent at its start")
    x0 = _any_perp(z0)
    y0 = _unit(_cross(z0, x0))
    frames = [(_pt(rail, params[0]), x0, y0, z0)]
    for k in range(1, len(params)):
        p_prev = frames[-1][0]
        x_prev = frames[-1][1]
        z_prev = frames[-1][3]
        p_i = _pt(rail, params[k])
        z_i = _tan(rail, params[k])
        if z_i is None:
            z_i = z_prev
        v1 = _sub(p_i, p_prev)
        c1 = _dot(v1, v1)
        if c1 < 1e-18:
            x_i = x_prev
        else:
            rL = _sub(x_prev, _scale(v1, 2.0 / c1 * _dot(v1, x_prev)))
            tL = _sub(z_prev, _scale(v1, 2.0 / c1 * _dot(v1, z_prev)))
            v2 = _sub(z_i, tL)
            c2 = _dot(v2, v2)
            x_i = rL if c2 < 1e-18 else _sub(rL, _scale(v2, 2.0 / c2 * _dot(v2, rL)))
        x_i = _unit(x_i) or _any_perp(z_i)
        y_i = _unit(_cross(z_i, x_i))
        frames.append((p_i, x_i, y_i, z_i))
    return frames


def _frame_plane(frame):
    o, x, y, _z = frame
    return r3.Plane(r3.Point3d(*o), r3.Vector3d(*x), r3.Vector3d(*y))


def sweep1_sections(rail, section, style="Freeform", up=None, stations=None, *,
                    closed=False, start_point=None, end_point=None,
                    shape_blending="Local", refit_tolerance=0.0):
    """The cross-section curve oriented into the frame at each station along `rail`.

    Returns a list of NurbsCurve copies of `section`, one per station, each moved
    from the rail-start frame into that station's frame (with optional `ClosedSweep`
    holonomy closure, `Point` start/end apex taper via `ShapeBlending`, and
    `RefitRail` rail refitting). This is the frame half of the sweep; :func:`sweep1`
    lofts the result.
    """
    st = style.lower()
    if st not in ("freeform", "roadlike"):
        raise ValueError(
            f"sweep frame style '{style}' not implemented; only 'Freeform' "
            f"(rotation-minimising) and 'Roadlike' (fixed up-axis) are built")
    plan = _native_sweep_options().validate_sweep_options(
        rail_count=1,
        rail_a_closed=_is_closed_rail(rail),
        section_count=0 if section is None else 1,
        closed_sweep=closed,
        has_start_point=start_point is not None,
        has_end_point=end_point is not None,
        maintain_height=False,
        shape_blending=shape_blending,
        refit_tolerance=refit_tolerance,
    )
    if plan.refit_enabled:
        rail = _bridge().refit_rail_curve(rail, plan.refit_tolerance)
    n = _default_stations(rail) if stations is None else int(stations)
    n = max(2, n)
    if plan.has_start_point or plan.has_end_point:
        # Ensure enough interior stations to express Local vs Global ShapeBlending.
        n = max(n, 9)
    params = _station_params(rail, n)
    if st == "roadlike":
        axis = _rail_up(rail, params) if up is None else _unit((up[0], up[1], up[2]))
        if axis is None:
            raise ValueError("sweep (Roadlike): the up axis is degenerate")
        frames = _roadlike_frames(rail, params, axis)
        if plan.closed_sweep and len(frames) >= 2:
            # OURS: snap the closing frame to frame 0 so ClosedSweep closes cleanly
            # with zero seam gap even when the rail tangent has a corner at the seam.
            frames[-1] = frames[0]
    else:
        frames = _freeform_frames(rail, params)
        if plan.closed_sweep:
            frames = _close_freeform_holonomy(frames)
            if len(frames) >= 2:
                frames[-1] = frames[0]
    scales = _native_sweep_options().compute_station_scales(
        len(frames),
        rail_count=1,
        has_start_point=plan.has_start_point,
        has_end_point=plan.has_end_point,
        shape_blending=plan.shape_blending,
    )
    base = section if isinstance(section, r3.NurbsCurve) else section.ToNurbsCurve()
    plane0 = _frame_plane(frames[0])
    out = []
    last_idx = len(frames) - 1
    for i, (fr, (sx, sy, sz)) in enumerate(zip(frames, scales)):
        origin = fr[0]
        if i == 0 and start_point is not None:
            origin = tuple(float(c) for c in start_point)
        elif i == last_idx and end_point is not None:
            origin = tuple(float(c) for c in end_point)
        target_plane = _frame_plane((origin, fr[1], fr[2], fr[3]))
        p2p = r3.Transform.PlaneToPlane(plane0, target_plane)
        if plan.has_start_point or plan.has_end_point:
            sc = r3.Transform.Scale(
                plane0,
                max(sx, _APEX_SCALE_FLOOR),
                max(sy, _APEX_SCALE_FLOOR),
                max(sz, _APEX_SCALE_FLOOR),
            )
            xf = r3.Transform.Multiply(p2p, sc)
        else:
            xf = p2p
        sec = base.Duplicate()
        sec.Transform(xf)
        out.append(sec)
    return out


def sweep1(rail, section, style="Freeform", up=None, stations=None, *,
           closed=False, start_point=None, end_point=None,
           shape_blending="Local", refit_tolerance=0.0):
    """Sweep `section` along `rail`. Returns a Brep.

    The section is oriented into the frame at each station (`sweep1_sections`) and the
    swept sections are SKINNED -- interpolated across, so the surface passes through every
    station AND is smooth (degree 3) along the rail.

    Options validated in Rust (`native_sweep_options`):
    * `closed=True`: requires a closed rail and cannot combine with `Point`.
    * `start_point` / `end_point`: tapers start and/or end toward an apex point using
      `shape_blending` (`'Local'` cubic Hermite S-curve or `'Global'` linear taper).
    * `refit_tolerance > 0`: refits the rail to a smooth cubic NURBS within tolerance.

    The stations are still SAMPLES of the rail, so the surface remains an approximation of
    the ideal swept surface -- but a SMOOTH one that passes through its samples, which is
    what the reference CAD application's own tolerance-fitted sweep is. The approximation's deviation is measured.

    A CLOSED rail yields a geometrically closed surface automatically: its first and last
    stations coincide, so the first and last sections do too (use `Roadlike` with a
    fixed up for a clean seam -- a rotation-minimising frame has holonomy around a loop
    and would meet itself twisted). Raises ValueError for an unbuilt style or invalid
    option combination, and `ExactSweepRefused` when the exact route applies but cannot run.
    """
    st = str(style).lower()
    if st not in ("freeform", "roadlike"):
        sweep1_sections(rail, section, style=style, up=up, stations=2)   # raises by name
    plan = _native_sweep_options().validate_sweep_options(
        rail_count=1,
        rail_a_closed=_is_closed_rail(rail),
        section_count=0 if section is None else 1,
        closed_sweep=closed,
        has_start_point=start_point is not None,
        has_end_point=end_point is not None,
        maintain_height=False,
        shape_blending=shape_blending,
        refit_tolerance=refit_tolerance,
    )
    # EXACT FIRST. OCCT's MakePipeShell sweeps the section itself: a circle along a quarter
    # arc is ONE TORUS face, exact to
    # 3.8e-15, where the skinned sweep below missed the ideal torus by 1.7e-5. It carries a
    # `sweep1` recipe, so it booleans and survives save/reload. An explicit `stations` asks
    # for the sampled construction, which is kept for that.
    #
    # When that exact route APPLIES but cannot run (no kernel, an unserializable curve, a
    # replay failure such as the supervised worker not starting), the sweep is REFUSED by
    # name (`ExactSweepRefused`). It never falls through to the sampled skin below.
    if (stations is None and not plan.has_start_point
            and not plan.has_end_point and not plan.refit_enabled):
        exact = _sweep1_occt(rail, section, st, up, closed=plan.closed_sweep)
        if exact is not None:
            return exact
    sections = sweep1_sections(
        rail, section, style=style, up=up, stations=stations,
        closed=plan.closed_sweep, start_point=start_point, end_point=end_point,
        shape_blending=plan.shape_blending, refit_tolerance=plan.refit_tolerance,
    )
    return _bridge().loft_brep(sections, style="Smooth", align=False)


def _sweep1_occt(rail, section, style, up, *, closed=False):
    """The OCCT sweep; None ONLY when the exact route does not apply (a non-planar rail, or
    a Roadlike up that is not the rail-plane normal), which keeps the documented sampled
    construction. Where it applies, any failure raises `ExactSweepRefused`.
    Freeform = corrected Frenet (rotation-minimising); Roadlike = a constant binormal, which
    IS sweep1.htm's construction (x = tangent x up, y = x x tangent: y is `up` projected
    perpendicular to the tangent, OCCT's binormal)."""
    b = _bridge()
    # ONLY A PLANAR RAIL. For a rectangle swept along a non-planar cubic, OCCT's frames
    # differ: corrected Frenet sits 5.7e-3 off
    # the converged rotation-minimising frame, and its constant-binormal law 2.8e-2 off
    # the reference CAD application's Roadlike construction. On a planar rail both coincide with the sampled frames to the
    # sweep tolerance (6.7e-8), because the binormal is then the constant plane normal. A
    # non-planar rail keeps the sampled construction (which `loft_brep` gives an exact
    # recipe), rather than silently changing what Freeform/Roadlike mean.
    params = _station_params(rail, _default_stations(rail))
    normal = _rail_up(rail, params)
    try:
        planar = bool(rail.IsPlanar())
    except Exception:  # noqa: BLE001
        planar = False
    if not planar or normal is None:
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
    if closed:
        recipe["closed"] = True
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
    # ANALYTIC FIRST. OCCT sweeps a circle along a rail into a single exact surface --
    # MEASURED, a quarter-circle rail gives one TORUS face, and capped its volume matches an
    # exact quarter-torus to 1.4e-14 %. The skinned loft below is smooth but can never
    # be exact, because its stations are samples: it missed the ideal torus by 3.8e-05.
    #
    # Only the default frame styles go this way. `Roadlike` with an explicit `up`, or a caller
    # supplying its own `stations`, asks for a specific framing that MakePipe does not take, so
    # those keep the loft route rather than silently ignoring the request.
    cp = str(cap).lower()
    if up is None and stations is None and str(style).lower() == "freeform":
        if cp in ("none", "flat"):
            b = _bridge()
            analytic = b.pipe_occt(rail, radius, cap=(cp == "flat"))
            if analytic is not None:
                return analytic
            # The exact route applied and could not run: refuse by name. Never substitute
            # the sampled skin (which an explicit style/up/stations still asks for below).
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

def _rail_point_at_fraction(rail, f):
    """The point at NORMALISED ARC-LENGTH fraction `f` (0..1) along `rail` -- NOT
    parameter `f`, which on a non-uniform curve lands somewhere else. This is the
    correspondence that keeps the two rails in step."""
    al = _arclength()
    d = rail.Domain
    if f <= 0.0:
        return _pt(rail, d.T0)
    if f >= 1.0:
        return _pt(rail, d.T1)
    total = al.length_of(rail)
    return _pt(rail, al.parameter_at_length(rail, f * total))


def _transport_up(up, direction):
    """`up` made perpendicular to `direction` (minimal twist), or a fresh perpendicular
    if it collapses."""
    d = _unit(direction)
    if d is None:
        return (0.0, 0.0, 1.0)
    perp = _sub(up, _scale(d, _dot(up, d)))
    return _unit(perp) or _any_perp(d)


def sweep2_sections(rail_a, rail_b, section, stations=None, *,
                    maintain_height=False, closed=False, start_point=None,
                    end_point=None, shape_blending="Local", refit_tolerance=0.0):
    """The cross-section scaled+oriented to SPAN the two rails at each station.

    At station `i` the two rails are sampled at the SAME normalised arc-length
    fraction (`_rail_point_at_fraction`) giving `A_i` on rail A and `B_i` on rail B.
    * Default (`maintain_height=False`): uniform similarity scale (width and height).
    * `maintain_height=True`: width-only scale along the rail-to-rail span axis,
      preserving the cross-section's height.
    * `closed=True`: requires both rails closed and closes the seam smoothly.
    * `start_point` / `end_point`: tapers start and/or end toward an apex point
      using `shape_blending` (`'Local'` or `'Global'`).
    * `refit_tolerance > 0`: refits both rails to cubic NURBS within tolerance.
    """
    plan = _native_sweep_options().validate_sweep_options(
        rail_count=2,
        rail_a_closed=_is_closed_rail(rail_a),
        rail_b_closed=_is_closed_rail(rail_b),
        section_count=0 if section is None else 1,
        closed_sweep=closed,
        has_start_point=start_point is not None,
        has_end_point=end_point is not None,
        maintain_height=maintain_height,
        shape_blending=shape_blending,
        refit_tolerance=refit_tolerance,
    )
    if plan.refit_enabled:
        b = _bridge()
        rail_a = b.refit_rail_curve(rail_a, plan.refit_tolerance)
        rail_b = b.refit_rail_curve(rail_b, plan.refit_tolerance)

    base = section if isinstance(section, r3.NurbsCurve) else section.ToNurbsCurve()
    p0 = base.PointAtStart
    p1 = base.PointAtEnd
    P0 = (p0.X, p0.Y, p0.Z)
    P1 = (p1.X, p1.Y, p1.Z)
    base_len = _norm(_sub(P1, P0))
    if base_len < 1e-9:
        raise ValueError(
            "sweep2: the section's endpoints coincide, so it cannot span two rails "
            "(its start follows rail A and its end follows rail B)")
    dir_base = _unit(_sub(P1, P0))
    up_base = _any_perp(dir_base)
    plane0 = r3.Plane(r3.Point3d(*P0), r3.Vector3d(*dir_base), r3.Vector3d(*up_base))

    n = stations if stations is not None else max(_default_stations(rail_a),
                                                  _default_stations(rail_b))
    n = max(2, int(n))
    if plan.has_start_point or plan.has_end_point:
        n = max(n, 9)

    station_pts = []
    spans = []
    for i in range(n):
        f = i / (n - 1)
        a = _rail_point_at_fraction(rail_a, f)
        b_pt = _rail_point_at_fraction(rail_b, f)
        span = _sub(b_pt, a)
        length = _norm(span)
        if length < 1e-9:
            raise ValueError(
                f"sweep2: the two rails meet at station {i} (fraction {f:.3f}), so the "
                f"section has zero width there")
        station_pts.append((a, _unit(span)))
        spans.append(length)

    scales = _native_sweep_options().compute_station_scales(
        n,
        rail_count=2,
        base_span=base_len,
        station_spans=spans,
        maintain_height=plan.maintain_height,
        has_start_point=plan.has_start_point,
        has_end_point=plan.has_end_point,
        shape_blending=plan.shape_blending,
    )

    out = []
    last_idx = n - 1
    up0 = _transport_up(up_base, station_pts[0][1])
    for i, ((a, dir_i), (sx, sy, sz)) in enumerate(zip(station_pts, scales)):
        origin = a
        if i == 0 and start_point is not None:
            origin = tuple(float(c) for c in start_point)
        elif i == last_idx and end_point is not None:
            origin = tuple(float(c) for c in end_point)
        up_i = up0 if (plan.closed_sweep and i == last_idx) else _transport_up(up_base, dir_i)
        if plan.closed_sweep and i == last_idx:
            # OURS: close Sweep2's closing frame onto station 0 so the first and last
            # swept sections coincide geometrically at the seam (< 1e-6).
            origin, dir_i = station_pts[0]
            sx, sy, sz = scales[0]
        plane_i = r3.Plane(r3.Point3d(*origin), r3.Vector3d(*dir_i), r3.Vector3d(*up_i))
        if not plan.maintain_height and not plan.has_start_point and not plan.has_end_point:
            sc = r3.Transform.Scale(r3.Point3d(*P0), sx)
        else:
            sc = r3.Transform.Scale(
                plane0,
                max(sx, _APEX_SCALE_FLOOR),
                max(sy, _APEX_SCALE_FLOOR),
                max(sz, _APEX_SCALE_FLOOR),
            )
        xf = r3.Transform.Multiply(r3.Transform.PlaneToPlane(plane0, plane_i), sc)
        sec = base.Duplicate()
        sec.Transform(xf)
        out.append(sec)
    return out


def sweep2(rail_a, rail_b, section, stations=None, maintain_height=False,
           closed=False, *, start_point=None, end_point=None,
           shape_blending="Local", refit_tolerance=0.0):
    """Sweep `section` along TWO rails. Returns a Brep.

    The section's START follows `rail_a` and its END follows `rail_b`; both rails are
    stationed by NORMALISED ARC LENGTH so they stay in correspondence.

    Options validated in Rust (`native_sweep_options`):
    * `maintain_height=True`: scale width only along the rail-to-rail span, keeping
      section height unchanged.
    * `closed=True`: requires both rails closed and closes the sweep loop smoothly.
    * `start_point` / `end_point`: tapers start and/or end toward an apex point using
      `shape_blending` (`'Local'` or `'Global'`).
    * `refit_tolerance > 0`: refits both rails to cubic NURBS within tolerance.
    """
    sections = sweep2_sections(
        rail_a, rail_b, section, stations=stations,
        maintain_height=maintain_height, closed=closed,
        start_point=start_point, end_point=end_point,
        shape_blending=shape_blending, refit_tolerance=refit_tolerance,
    )
    # SKINNED, not ruled: lofting 'Straight' made a sweep along curved rails a fan of flat
    # strips. `loft_brep` records the result's own faces as its recipe (`brep_data`), so a
    # Sweep2 now has an OCCT master and booleans exactly. OCCT has no two-rail sweep that
    # SCALES the section to span the rails (MakePipeShell's auxiliary spine only orients),
    # so the geometry stays this construction.
    return _bridge().loft_brep(sections, style="Smooth", align=False)
