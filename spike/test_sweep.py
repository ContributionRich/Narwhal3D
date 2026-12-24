"""Sweep1, Pipe, and Sweep2 kernel and Blender display tests."""
import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
# NOT `ROOT/narwhal3d`: that directory holds `select.py`, which then shadows the stdlib
# `select` -- MEASURED, `subprocess` failed to import, the supervised kernel worker could not
# start, and the sweep's exact route never ran under this interpreter.

import rhino3dm as r3  # noqa: E402

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name, relpath):
    path = os.path.join(ROOT, relpath)
    spec = importlib.util.spec_from_file_location(name, path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


kernel = _load("narwhal3d.kernel", "narwhal3d/kernel/__init__.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")


def as_bmesh(spec, via=None):
    """The mesh the runtime publishes for a recorded display mesh, read back as a BMesh
    (the Python BMesh display builder was retired, docs/NATIVE_SCENE_PUBLICATION.md)."""
    import bmesh
    import bpy
    me = (via or bridge).publish_display_mesh("display probe", spec)
    bm = bmesh.new()
    bm.from_mesh(me)
    bpy.data.meshes.remove(me)
    return bm

sweep = _load("narwhal3d.sweep", "narwhal3d/sweep.py")
nearest = _load("narwhal3d.nearest", "narwhal3d/nearest.py")
native_arclength = _load("narwhal3d.native_arclength", "narwhal3d/native_arclength.py")

failures = []
checks = 0


def check(cond, msg):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)


def _vec(p):
    return (p.X, p.Y, p.Z)


def _dot(a, b):
    return sum(i * j for i, j in zip(a, b))


def _unit(a):
    n = math.sqrt(_dot(a, a))
    return tuple(i / n for i in a) if n else None


def _station_params(rail, n):
    return sweep._sweep_frames().sweep1_frames(rail, stations=n)[0]


def section_fit(sec, n=48):
    """(unit normal, mean radius, centroid) of a planar closed section curve."""
    d = sec.Domain
    pts = [_vec(sec.PointAt(d.T0 + (d.T1 - d.T0) * i / n)) for i in range(n)]
    c = (sum(p[0] for p in pts) / n, sum(p[1] for p in pts) / n,
         sum(p[2] for p in pts) / n)
    nx = ny = nz = 0.0
    for i in range(n):
        a = [p - q for p, q in zip(pts[i], c)]
        b = [p - q for p, q in zip(pts[(i + 1) % n], c)]
        nx += a[1] * b[2] - a[2] * b[1]
        ny += a[2] * b[0] - a[0] * b[2]
        nz += a[0] * b[1] - a[1] * b[0]
    normal = _unit((nx, ny, nz)) or (0.0, 0.0, 1.0)
    radius = sum(math.dist(p, c) for p in pts) / n
    return normal, radius, c


def tangent(rail, t):
    return _unit(_vec(rail.TangentAt(t)))


# ===========================================================================
# 1. a circle swept along a STRAIGHT rail is a cylinder. ---------------------
# ===========================================================================
R_CYL = 3.0
circ_cyl = r3.Circle(r3.Point3d(0, 0, 0), R_CYL).ToNurbsCurve()
rail_line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 10)).ToNurbsCurve()
cyl = sweep.sweep1(rail_line, circ_cyl, style="Roadlike", up=(0, 1, 0))
check(cyl is not None and len(cyl.Faces) == 1,
      f"cylinder sweep: expected a 1-face Brep, got {cyl}")
check(cyl is not None and cyl.IsSolid is False,
      "an open-ended swept tube must NOT be solid (no caps)")
cyl_secs = sweep.sweep1_sections(rail_line, circ_cyl, style="Roadlike", up=(0, 1, 0))
for i, s in enumerate(cyl_secs):
    n, r, c = section_fit(s)
    check(abs(r - R_CYL) < 1e-9, f"cylinder station {i}: radius {r:.6f} != {R_CYL}")
    check(abs(abs(_dot(n, (0, 0, 1))) - 1.0) < 1e-9,
          f"cylinder station {i}: section not perpendicular to the Z rail")
print(f"cylinder: {len(cyl_secs)} stations, radius {R_CYL}, open tube")

# ===========================================================================
# 2. a circle swept along a CURVED rail keeps a CONSTANT, PERPENDICULAR section
#    -- this is the frame test (a wrong frame makes |n.t| vary / radius wander).
# ===========================================================================
R_TUBE = 1.0
# a curved rail whose START TANGENT is +Z, so the XY circle starts perpendicular.
rail_curve = r3.NurbsCurve.CreateControlPointCurve(
    [r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 5), r3.Point3d(5, 0, 10),
     r3.Point3d(10, 0, 10)], 3)
circ_tube = r3.Circle(r3.Point3d(0, 0, 0), R_TUBE).ToNurbsCurve()
for style, up in (("Freeform", None), ("Roadlike", (0, 1, 0))):
    secs = sweep.sweep1_sections(rail_curve, circ_tube, style=style, up=up)
    params = _station_params(rail_curve, len(secs))
    dots, rads, offs = [], [], []
    for i, s in enumerate(secs):
        n, r, c = section_fit(s)
        t = tangent(rail_curve, params[i])
        dots.append(abs(_dot(n, t)))
        rads.append(r)
        offs.append(math.dist(c, _vec(rail_curve.PointAt(params[i]))))
    check(max(rads) - min(rads) < 1e-9 and abs(rads[0] - R_TUBE) < 1e-9,
          f"{style}: section radius wandered {min(rads):.6f}..{max(rads):.6f}")
    check(min(dots) > 1.0 - 1e-6,
          f"{style}: a section is not perpendicular to the rail (min |n.t| "
          f"{min(dots):.6f}) -- the frame does not reorient")
    check(max(offs) < 1e-9,
          f"{style}: a section centre drifted off the rail ({max(offs):.2e})")
    print(f"curved {style}: {len(secs)} stations, |n.t| in "
          f"[{min(dots):.5f},{max(dots):.5f}], radius {R_TUBE}")

# ===========================================================================
# 3. the surface interpolates the section at the rail's START and END. -------
# ===========================================================================
ends = sweep.sweep1_sections(rail_curve, circ_tube, style="Freeform")
_, r0, c0 = section_fit(ends[0])
_, r1, c1 = section_fit(ends[-1])
check(math.dist(c0, _vec(rail_curve.PointAtStart)) < 1e-9,
      "start section is not centred on the rail start")
check(math.dist(c1, _vec(rail_curve.PointAtEnd)) < 1e-9,
      "end section is not centred on the rail end")
# the first section is the input section, unmoved (identity at station 0).
in_n, in_r, in_c = section_fit(circ_tube)
check(abs(r0 - in_r) < 1e-9 and math.dist(c0, in_c) < 1e-9,
      "start section is not the untouched input section")
print(f"ends: start centre {tuple(round(x,3) for x in c0)}, "
      f"end centre {tuple(round(x,3) for x in c1)}")

# ===========================================================================
# 4. a CLOSED rail produces a geometrically closed surface (first ~ last). ----
# ===========================================================================
rail_closed = r3.Circle(r3.Point3d(0, 0, 0), 8.0).ToNurbsCurve()
sec_closed = r3.Circle(r3.Point3d(8, 0, 0), 1.0).ToNurbsCurve()
csecs = sweep.sweep1_sections(rail_closed, sec_closed, style="Roadlike", up=(0, 0, 1))
seam = math.dist(_vec(csecs[0].PointAtStart), _vec(csecs[-1].PointAtStart))
check(seam < 1e-6,
      f"closed rail: first and last sections do not coincide (seam {seam:.2e}) -- "
      f"the surface is not closed")
try:
    cbrep = sweep.sweep1(rail_closed, sec_closed, style="Roadlike", up=(0, 0, 1))
except ValueError as e:      # ExactSweepRefused: the exact route could not run here
    cbrep = None
    check(False, f"closed sweep: the exact route must run under this interpreter ({e})")
cbrep_master = kernel.master_of(cbrep) if cbrep is not None else None
occt = bridge._occt()
check(cbrep_master is not None and occt is not None and occt.is_valid(cbrep_master),
      f"closed sweep analytic master invalid: {cbrep_master}")
print(f"closed: {len(csecs)} stations, seam gap {seam:.2e}")

# ===========================================================================
# 4b. the EXACT route failing is REFUSED by name -- never the sampled skin. ----
#     The failure is the one MEASURED in the field: the supervised worker cannot start.
# ===========================================================================
import select as _select  # noqa: E402

check(hasattr(_select, "select") and not os.path.abspath(
          getattr(_select, "__file__", "") or "").startswith(os.path.join(ROOT, "narwhal3d")),
      f"the stdlib `select` is shadowed by {getattr(_select, '__file__', None)}")
_ob = sys.modules.get("narwhal3d.kernel.occt_backend")
check(_ob is not None and occt is _ob, "the sweep's kernel is the occt_backend under test")
_real_replay, _real_loft = _ob.from_recipe, bridge.loft_brep
_lofts = []


def _worker_down(recipe, _depth=0):
    raise _ob.KernelError("the supervised Cap worker could not start (forced by the test)")


def _counting_loft(*a, **k):
    _lofts.append(1)
    return _real_loft(*a, **k)


_NONPLANAR = r3.NurbsCurve.CreateControlPointCurve(
    [r3.Point3d(0, 0, 0), r3.Point3d(5, 0, 3), r3.Point3d(10, 5, 0), r3.Point3d(10, 10, 4)], 3)
check(not _NONPLANAR.IsPlanar(), "the non-planar rail really is non-planar")
_ob.from_recipe, bridge.loft_brep = _worker_down, _counting_loft
try:
    for _label, _call in (
            ("closed Roadlike", lambda: sweep.sweep1(rail_closed, sec_closed,
                                                     style="Roadlike", up=(0, 0, 1))),
            ("curved Freeform", lambda: sweep.sweep1(rail_closed, sec_closed)),
            ("pipe", lambda: sweep.pipe(rail_closed, 1.0, cap="None")),
            # NON-PLANAR: Sweep1 itself would take the sampled route here, so only the pipe's
            # own refusal stands between a failed exact pipe and a sampled skin.
            ("pipe on a non-planar rail", lambda: sweep.pipe(_NONPLANAR, 1.0, cap="Flat"))):
        _out, _err = None, None
        try:
            _out = _call()
        except Exception as e:  # noqa: BLE001 -- the TYPE is checked below
            _err = e
        check(isinstance(_err, sweep.ExactSweepRefused),
              f"{_label}: the refusal must be ExactSweepRefused, got {_err!r}")
        check(_out is None and _err is not None and "exact sweep refused" in str(_err)
              and "could not start" in str(_err),
              f"{_label}: a failed exact route must refuse by name, got {_out!r} / {_err!r}")
    check(not _lofts, f"a failed exact route fell back to the sampled loft {len(_lofts)}x")
    check("could not start" in (bridge.last_occt_decline() or ""),
          f"the refusal reason is recorded ({bridge.last_occt_decline()!r})")
finally:
    _ob.from_recipe, bridge.loft_brep = _real_replay, _real_loft

# No kernel at all: the planar-rail sweep and the pipe still refuse rather than skin.
_real_occt = bridge._occt
bridge._occt = lambda: None
try:
    for _label, _call in (("sweep1", lambda: sweep.sweep1(rail_closed, sec_closed)),
                          ("pipe", lambda: sweep.pipe(rail_closed, 1.0))):
        _err = None
        try:
            _call()
        except Exception as e:  # noqa: BLE001
            _err = e
        check(isinstance(_err, sweep.ExactSweepRefused) and "unavailable" in str(_err),
              f"{_label} without a kernel must refuse by name, got {_err!r}")
finally:
    bridge._occt = _real_occt

# The SAMPLED route (an explicit station count asks for it) on the same input: the section lies
# IN the rail's plane, so the skin covers the planar annulus twice and its master is an
# invalid PLANE face. That must be refused, not registered as exact geometry.
_out, _err = None, None
try:
    _out = sweep.sweep1(rail_closed, sec_closed, style="Roadlike", up=(0, 0, 1), stations=73)
except ValueError as e:
    _err = e
check(_out is None and _err is not None and "not a valid face" in str(_err),
      f"an invalid sampled skin must be refused, got {_out!r} / {_err!r}")
print("exact-route failure: refused by name, no sampled substitute; invalid skin refused")

# ===========================================================================
# 5. an unbuilt frame style is REFUSED with its own name. --------------------
# ===========================================================================
for style in ("Developable", "AlignWithSurface", "RoadlikeTop"):
    raised = False
    msg = ""
    try:
        sweep.sweep1(rail_line, circ_cyl, style=style)
    except ValueError as e:
        raised = True
        msg = str(e)
    check(raised and f"'{style}'" in msg,
          f"style '{style}' must refuse by name (raised={raised}, msg={msg!r})")

# ===========================================================================
# Pipe: a round tube along a curve (Sweep1 + circular section + cap).
# ===========================================================================
R_PIPE = 2.0
pipe_secs = sweep.pipe_sections(rail_curve, R_PIPE, style="Freeform")
ppar = _station_params(rail_curve, len(pipe_secs))
p_rads, p_dots = [], []
for i, s in enumerate(pipe_secs):
    n, r, c = section_fit(s)
    p_rads.append(r)
    p_dots.append(abs(_dot(n, tangent(rail_curve, ppar[i]))))
check(max(p_rads) - min(p_rads) < 1e-9 and abs(p_rads[0] - R_PIPE) < 1e-9,
      f"pipe radius wandered {min(p_rads):.6f}..{max(p_rads):.6f} (want {R_PIPE})")
check(min(p_dots) > 1.0 - 1e-6,
      f"a pipe section is not perpendicular to the rail (min |n.t| {min(p_dots):.6f})")

# Cap=None leaves the tube OPEN (not solid).
pipe_open = sweep.pipe(rail_line, R_PIPE, cap="None")
check(pipe_open is not None and pipe_open.IsSolid is False,
      "pipe Cap=None must be an open tube (IsSolid False)")
# Check radius on the analytic master when available because a tessellated display
# proxy may sit a chord tolerance inside the true surface.
_m = kernel.master_of(pipe_open)
if _m is not None:
    # Read the CYLINDER'S OWN RADIUS, not a bounding box. `BRepBndLib.Add_s` returns a hull
    # that overshoots -- MEASURED, X came out +/-2.00559 for R=2 even with SetGap(0) -- so a
    # bbox cannot test an exact radius either way. The analytic surface knows its radius, which
    # is the whole point of having analytic geometry.
    probes = _load("native_shape_probes", "spike/native_shape_probes.py")
    _radii = [f["p"][0] for f in probes.face_facts(_m) if f["type"] == probes.CYLINDER]
    check(len(_radii) == 1 and abs(_radii[0] - R_PIPE) < 1e-12,
          f"a straight pipe is exactly ONE CYLINDER face of radius {_radii} "
          f"(want [{R_PIPE}]) -- the skinned loft gave a degree-3 B-spline approximating it")
else:
    _bb = pipe_open.GetBoundingBox()
    check(abs(_bb.Max.X - R_PIPE) < 1e-6 and abs(_bb.Min.X + R_PIPE) < 1e-6
          and abs(_bb.Max.Y - R_PIPE) < 1e-6 and abs(_bb.Min.Y + R_PIPE) < 1e-6,
          f"pipe radius bbox wrong: X[{_bb.Min.X},{_bb.Max.X}] Y[{_bb.Min.Y},{_bb.Max.Y}]")

# Cap=Round (hemispherical) and an unknown cap and a bad radius each refuse by name.
for cap in ("Round", "Spherical"):
    raised = False
    msg = ""
    try:
        sweep.pipe(rail_line, R_PIPE, cap=cap)
    except ValueError as e:
        raised = True
        msg = str(e)
    check(raised and ("Round" in msg or "unknown" in msg),
          f"pipe cap '{cap}' must refuse by name (raised={raised}, msg={msg!r})")
raised = False
try:
    sweep.pipe(rail_line, -1.0)
except ValueError:
    raised = True
check(raised, "pipe with a non-positive radius must be refused")
print(f"pipe: {len(pipe_secs)} sections, radius {R_PIPE}, open tube; caps gated")

# ===========================================================================
# Sweep2: a section along two rails.
# ===========================================================================
def _line(p, q):
    return r3.LineCurve(r3.Point3d(*p), r3.Point3d(*q)).ToNurbsCurve()


# 1. a straight section between two PARALLEL straight rails -> a flat ruled surface.
ra = _line((0, 0, 0), (10, 0, 0))
rb = _line((0, 5, 0), (10, 5, 0))
sect = _line((0, 0, 0), (0, 5, 0))
s2 = sweep.sweep2(ra, rb, sect)
check(s2 is not None and len(s2.Faces) == 1 and s2.IsValid,
      f"parallel-rail sweep2 should be one valid face, got {s2}")
_bb2 = s2.GetBoundingBox()
check(abs(_bb2.Max.X - 10) < 1e-6 and abs(_bb2.Max.Y - 5) < 1e-6
      and abs(_bb2.Max.Z) < 1e-6,
      f"flat ruled surface bbox wrong: {(_bb2.Max.X, _bb2.Max.Y, _bb2.Max.Z)}")
print("parallel sweep: 1 flat face, bbox 10x5")

# 2. rails of DIFFERENT LENGTH: the section meets BOTH at every station, and the
#    stations are at equal NORMALISED ARC fractions -- the correspondence check
#    (it fails if the rails are stationed independently by PARAMETER). Arc rails are
#    used so parameter != arc length and the discriminator actually bites.
arc_a = r3.NurbsCurve.CreateFromArc(
    r3.Arc(r3.Point3d(0, 0, 0), r3.Vector3d(0, 1, 0), r3.Point3d(6, 0, 6)))
arc_b = r3.NurbsCurve.CreateFromArc(
    r3.Arc(r3.Point3d(0, 4, 0), r3.Vector3d(0, 1, 0), r3.Point3d(3, 4, 3)))   # shorter
SEC2 = _line((0, 0, 0), (0, 4, 0))
secs2 = sweep.sweep2_sections(arc_a, arc_b, SEC2, stations=7)
La = native_arclength.length_of(arc_a)
Lb = native_arclength.length_of(arc_b)
worst_off = worst_frac = 0.0
for i, s in enumerate(secs2):
    f = i / (len(secs2) - 1)
    sa = (s.PointAtStart.X, s.PointAtStart.Y, s.PointAtStart.Z)
    se = (s.PointAtEnd.X, s.PointAtEnd.Y, s.PointAtEnd.Z)
    ra_hit = nearest.closest_point_on_curve(arc_a, sa)
    rb_hit = nearest.closest_point_on_curve(arc_b, se)
    worst_off = max(worst_off, ra_hit.distance, rb_hit.distance)
    frac_a = native_arclength.length_of(arc_a, arc_a.Domain.T0, ra_hit.t) / La
    worst_frac = max(worst_frac, abs(frac_a - f))
check(worst_off < 1e-6,
      f"a sweep2 section endpoint strays off its rail: worst {worst_off:.2e}")
check(worst_frac < 1e-4,
      f"sweep2 stations are not at equal ARC fractions (worst {worst_frac:.2e}) -- "
      f"the rails were stationed by parameter, not normalised arc length")
print(f"different-length arcs: endpoint off {worst_off:.1e}, arc-frac err {worst_frac:.1e}")

# 3. the surface interpolates the section at the START (sections[0] spans the two
#    rail starts).
first = secs2[0]
check(math.dist((first.PointAtStart.X, first.PointAtStart.Y, first.PointAtStart.Z),
                (arc_a.PointAtStart.X, arc_a.PointAtStart.Y, arc_a.PointAtStart.Z)) < 1e-9
      and math.dist((first.PointAtEnd.X, first.PointAtEnd.Y, first.PointAtEnd.Z),
                    (arc_b.PointAtStart.X, arc_b.PointAtStart.Y, arc_b.PointAtStart.Z)) < 1e-9,
      "sweep2 start section does not span the two rail starts")

# 4. Sweep2 MaintainHeight=True scales width only while preserving height;
#    ClosedSweep=True and Point are refused by name as not implemented yet.
ra_div = _line((0, 0, 0), (10, 0, 0))
rb_div = _line((0, 4, 0), (10, 8, 0))   # span doubles from 4 -> 8
arch = r3.NurbsCurve.CreateControlPointCurve(
    [r3.Point3d(0, 0, 0), r3.Point3d(0, 2, 3), r3.Point3d(0, 4, 0)], 2)
mh_secs = sweep.sweep2_sections(ra_div, rb_div, arch, stations=5, maintain_height=True)
un_secs = sweep.sweep2_sections(ra_div, rb_div, arch, stations=5, maintain_height=False)
mh_end_bb = mh_secs[-1].GetBoundingBox()
un_end_bb = un_secs[-1].GetBoundingBox()
mh_start_bb = mh_secs[0].GetBoundingBox()
check(abs((mh_end_bb.Max.Y - mh_end_bb.Min.Y) - 8.0) < 1e-6,
      f"MaintainHeight end width should double to 8, got {mh_end_bb.Max.Y - mh_end_bb.Min.Y}")
check(abs((mh_end_bb.Max.Z - mh_end_bb.Min.Z) - (mh_start_bb.Max.Z - mh_start_bb.Min.Z)) < 1e-6,
      f"MaintainHeight end height must stay constant ({mh_start_bb.Max.Z} vs {mh_end_bb.Max.Z})")
check(un_end_bb.Max.Z > mh_end_bb.Max.Z * 1.5,
      f"default Sweep2 must scale height with width ({un_end_bb.Max.Z} vs {mh_end_bb.Max.Z})")
s2_mh = sweep.sweep2(ra_div, rb_div, arch, maintain_height=True)
check(s2_mh is not None and len(s2_mh.Faces) == 1 and s2_mh.IsValid,
      f"MaintainHeight sweep2 must produce a valid exact Brep, got {s2_mh}")

# ClosedSweep and Point must refuse by name as not implemented yet.
for label, kwargs, needle in (
    ("closed=True", {"closed": True}, "ClosedSweep"),
    ("start_point", {"start_point": (0, 0, 0)}, "Point"),
    ("end_point", {"end_point": (10, 0, 0)}, "Point"),
):
    raised = False
    msg = ""
    try:
        sweep.sweep2(ra, rb, sect, **kwargs)
    except ValueError as e:
        raised = True
        msg = str(e)
    check(raised and needle in msg and "not implemented" in msg.lower(),
          f"sweep2 {label} must refuse by name (raised={raised}, msg={msg!r})")

# 5. a section whose endpoints coincide cannot span two rails -> refused by name.
raised = False
try:
    sweep.sweep2(ra, rb, r3.Circle(r3.Point3d(0, 0, 0), 1.0).ToNurbsCurve())
except ValueError as e:
    raised = "endpoints coincide" in str(e)
check(raised, "sweep2 with a closed/zero-span section must be refused by name")
print("sweep2: correspondence, interpolation, and options gated")

# ===========================================================================
# 7. the result TESSELLATES and DRAWS (bpy); a Flat cap makes a SOLID. --------
# ===========================================================================
try:
    import bpy  # noqa: F401
    HAVE_BPY = True
except Exception:
    HAVE_BPY = False

if HAVE_BPY:
    bm = as_bmesh(bridge.geometry_to_bmesh(cyl))
    nv, nf = len(bm.verts), len(bm.faces)
    check(nv > 0 and nf > 0, f"cylinder sweep drew an empty bmesh: {nv} v, {nf} f")
    finite = all(math.isfinite(v.co.x) and math.isfinite(v.co.y)
                 and math.isfinite(v.co.z) for v in bm.verts)
    check(finite, "swept cylinder bmesh has a non-finite vertex")
    rr = max(math.hypot(v.co.x, v.co.y) for v in bm.verts)
    check(abs(rr - R_CYL) < 0.05,
          f"swept cylinder mesh radius {rr:.4f} != {R_CYL}")
    print(f"sweep draw (bpy): {nv} verts, {nf} faces, radius {rr:.4f}")
    # A flat cap closes both planar ends into a solid.
    pipe_flat = sweep.pipe(rail_line, R_PIPE, cap="Flat")
    check(pipe_flat is not None and pipe_flat.IsSolid is True,
          f"pipe Cap=Flat must be a closed solid (IsSolid), got {pipe_flat}")
    pbm = as_bmesh(bridge.geometry_to_bmesh(pipe_flat))
    check(len(pbm.verts) > 0 and len(pbm.faces) > 0,
          "capped pipe drew an empty bmesh")
    print(f"flat cap (bpy): pipe IsSolid={pipe_flat.IsSolid}, "
          f"{len(pbm.faces)} faces")
    # A two-rail swept surface tessellates.
    s2bm = as_bmesh(bridge.geometry_to_bmesh(s2))
    check(len(s2bm.verts) > 0 and len(s2bm.faces) > 0,
          "sweep2 surface drew an empty bmesh")
    print(f"sweep2 draw (bpy): {len(s2bm.faces)} faces")
else:
    print("draw skipped (no bpy; Blender covers geometry_to_bmesh)")

# --- report ------------------------------------------------------------------
print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    for f in failures:
        print("FAIL:", f)
    sys.exit(1)
print("SWEEP1 + PIPE + SWEEP2 PASSED")
