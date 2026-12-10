#!/usr/bin/env python3
"""Interpolation host-adapter, rhino3dm builder, and smooth sweep/loft regression tests.

Numeric/property/ABI coverage lives in Rust (`interpolate_golden.rs`,
`interpolate_helpers_golden.rs`, `interpolate32_properties.rs`,
`curve_construction_host_cases.rs`).
"""
import importlib.util
import math
import os
from pathlib import Path
import sys
import tempfile
import types

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def _load(name, rel):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    setattr(pkg, name.split(".")[-1], mod)
    spec.loader.exec_module(mod)
    return mod


native = _load("narwhal3d.native_interpolate", "narwhal3d/native_interpolate.py")
interp = _load("narwhal3d.interpolate", "narwhal3d/interpolate.py")
checks = 0
failures = []


def check(cond, label):
    global checks
    checks += 1
    if cond:
        print(f"  ok   {label}")
    else:
        print(f"  FAIL {label}")
        failures.append(label)


def refusal(fn, args, message, cls=interp.InterpolationError):
    try:
        fn(*args)
    except cls as err:
        check(str(err) == message, f"{fn.__name__} refusal")
    else:
        check(False, f"{fn.__name__} accepted refused input")


PTS = [(0., 0., 0.), (1., 0., 0.), (3., 0., 0.)]
KNOTS = [0., 0., 0., 1., 1., 1.]
pm, cp, ip, ipp, sk = (interp.parameters, interp.closed_parameters, interp.interpolate_points,
                       interp.interpolate_points_periodic, interp.skin_control_net)
a_mat = [[1., 0.], [0., 2.]]
lu, perm = interp.lu_factor(a_mat)
check((lu, perm) == (a_mat, [0, 1]) and all(isinstance(i, int) for i in perm)
      and lu is not a_mat and all(x is not y for x, y in zip(lu, a_mat)), "lu_factor copy/int")
sol = interp.lu_solve(lu, perm, [[2., 4., 6., 8.], [4., 8., 12., 16.]])
check(sol == [[2., 4., 6., 8.], [2., 4., 6., 8.]]
      and all(isinstance(r, list) for r in sol), "lu_solve list rows")
cyc = interp.cyclic_tridiagonal_solve([0.] * 3, [2.] * 3, [0.] * 3,
                                      [(2., 4.), (6., 8.), (10., 12.)])
check(cyc == [(1., 2.), (3., 4.), (5., 6.)]
      and all(isinstance(r, tuple) for r in cyc), "cyclic tuple rows")
check(interp.lu_factor([]) == ([], []) and interp.averaged_knots([0.], 0) == [0., 1.]
      and sk([[], [], []]) == ([], KNOTS, 2)
      and sk([[p] for p in PTS], 3, "not-a-style") == sk([[p] for p in PTS], 3, "Uniform")
      and (interp.NATIVE_INTERPOLATE_MIN_POINTS, interp.NATIVE_SKIN_MIN_VALUES,
           interp.NATIVE_PERIODIC_MIN_POINTS) == (16, 64, 3), "empty/fallback/thresholds")

COINC = "points 1 and 2 are coincident, so a Chord parameterisation is undefined; remove the duplicate or use Uniform"
CLOSED_COINC = "points 2 and 0 are coincident, so a closed curve through them is undefined; remove the duplicate"
for fn, args, msg in (
    (pm, (PTS, "Unknown"),
     "knot style 'Unknown' not implemented; the reference CAD application's are Uniform, Chord, SqrtChrd"),
    (pm, (PTS[:1],), "interpolation needs at least 2 points (got 1)"),
    (pm, ([PTS[0], PTS[1], PTS[1]],), COINC),
    (cp, ([PTS[0], PTS[1], PTS[0]],), CLOSED_COINC),
    (interp.averaged_knots, ([0., 1.], 3), "a degree-3 interpolation needs at least 4 points (got 2)"),
    (interp.lu_factor, ([[1., 2.], [2., 4.]],), interp._SINGULAR),
    (ip, (PTS, 0), "degree must be >= 1 (got 0)"),
    (ip, (PTS, 2),
     "interpolation degree must be ODD (got 2); the reference CAD application's own CreateInterpolatedCurve documents 'Degree must be odd' and works best at 3"),
    (ipp, (PTS[:2],), "a closed interpolation needs at least 3 points (got 2)"),
    (sk, ([[PTS[0]], []],),
     "section 1 has 0 control points but section 0 has 1; make the sections compatible before skinning"),
    (ip, ([PTS[0], PTS[1], PTS[1]],), COINC),
    (ipp, ([PTS[0], PTS[1], PTS[0]],), CLOSED_COINC),
):
    refusal(fn, args, msg)
Z = "float division by zero"
for fn, args, msg in (
    (interp.averaged_knots, ([0., .5, 1.], 0), Z),
    (interp.lu_solve, ([[1., 0.], [0., 0.]], [0, 1], [[1.], [1.]]), Z),
    (interp.cyclic_tridiagonal_solve, ([0.] * 3, [0.] * 3, [0.] * 3, [(1.,)] * 3), Z),
    (interp.cyclic_tridiagonal_solve, ([0] * 3, [0] * 3, [0] * 3, [(1,)] * 3), "division by zero"),
):
    refusal(fn, args, msg, ZeroDivisionError)
refusal(interp.cyclic_tridiagonal_solve, ([0.] * 3, [1., 0., 1.], [0.] * 3, [(1.,)] * 3), interp._CLOSED_SINGULAR)

SECS = [[p] for p in PTS]
for fn, args, ctr in ((ip, (PTS[:2],), "_native_calls"), (ip, (PTS,), "_native_calls"),
                      (sk, (SECS,), "_native_skin_calls"), (ipp, (PTS,), "_native_periodic_calls")):
    before = getattr(native, ctr)
    fn(*args)
    check(getattr(native, ctr) == before + 1, f"{fn.__name__} native route")

check(ip(PTS, 10**100 + 1) == ip(PTS, 3) and sk(SECS, 10**100) == sk(SECS, 3), "huge degree clamp")
small_s = [[(float(i), 0., 0., 7.)] for i in range(3)]
big_s = [[(float(i), float(j), 0., 7.) for j in range(8)] for i in range(8)]
refusal(sk, (small_s, 0), Z, ZeroDivisionError)
refusal(sk, (big_s, 0, "Unknown"), Z, ZeroDivisionError)
check(sk(big_s, 0)[2] == 1 and len(sk(small_s, 1)[0][0][0]) == 4
      and len(sk(big_s, 1)[0][0][0]) == 3, "skinning thresholds")

for fn, args, ctr, is_skin in (
    (native.interpolate, (PTS, 3, "Chord"), "_native_calls", False),
    (native.skin_control_net, (SECS, 3, "Chord"), "_native_skin_calls", True),
    (native.interpolate_periodic, (PTS, "Chord"), "_native_periodic_calls", False),
):
    before = getattr(native, ctr)
    bad = [[(float("nan"), 0., 0.)] for _ in range(3)] if is_skin else [(float("nan"), 0., 0.)] * 3
    short = [[(0.,)] for _ in range(3)] if is_skin else [(0.,)] * 3
    check(fn(*(([],) + args[1:])) is None and fn(*(args[:-1] + ("not-a-style",))) is None
          and fn(*((bad,) + args[1:])) is None and fn(*((short,) + args[1:])) is None
          and getattr(native, ctr) == before, f"native.{fn.__name__} malformed")
check(native.skin_control_net([[(0., 0., 0.)], []], 3, "Chord") is None, "jagged skin")

INST = "; install the matching native core ("
UNAVAIL = "exact interpolation helper ABI v1 is unavailable" + INST + "no Python fallback)"
NO_RES = "required native interpolation returned no result" + INST + "protocol error; no Python fallback)"
BAD_FRAMING = "native interpolation returned invalid output framing" + INST + "protocol error; no Python fallback)"

orig_hb = native._helper_binding
try:
    native._helper_binding = None
    for fn, args in ((pm, (PTS,)), (ip, (PTS,)), (ipp, (PTS,)), (sk, (SECS,))):
        refusal(fn, args, UNAVAIL, RuntimeError)
    before_h = native._native_helper_calls
    for code in (0, -2, -4):
        native._helper_binding = lambda *a, c=code: c
        try:
            pm(PTS)
            check(False, f"helper {code}")
        except (RuntimeError if code == 0 else interp.InterpolationError):
            check(native._native_helper_calls == before_h, f"helper {code} refused")
finally:
    native._helper_binding = orig_hb

saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    with tempfile.TemporaryDirectory(prefix="interpolation-abi-") as tmp:
        os.environ["NARWHAL_PURE_CORE"] = str(Path(tmp) / "missing-native-core")
        refusal(ip, (PTS,), UNAVAIL, RuntimeError)
        check(native.interpolate(PTS, 3, "Chord") is None, "missing env returns None")
finally:
    os.environ.pop("NARWHAL_PURE_CORE", None) if saved_env is None else os.environ.__setitem__("NARWHAL_PURE_CORE", saved_env)
check(pm(PTS) == [0., 1 / 3, 1.], "env recovery")

for adapter, fn, args in (("interpolate", ip, (PTS,)), ("interpolate_periodic", ipp, (PTS,)),
                          ("skin_control_net", sk, (SECS,))):
    orig = getattr(native, adapter)
    try:
        setattr(native, adapter, lambda *a, **kw: None)
        refusal(fn, args, NO_RES, RuntimeError)
    finally:
        setattr(native, adapter, orig)

for binding, fn, args, ctr, sing in (
    ("_binding", ip, (PTS,), "_native_calls", interp._SINGULAR),
    ("_periodic_binding", ipp, (PTS,), "_native_periodic_calls", interp._CLOSED_SINGULAR),
    ("_skin_binding", sk, (SECS,), "_native_skin_calls", interp._SINGULAR),
):
    fn(*args)
    orig, before = getattr(native, binding), getattr(native, ctr)
    try:
        setattr(native, binding, lambda *a: 0)
        refusal(fn, args, BAD_FRAMING, RuntimeError)
        setattr(native, binding, lambda *a: -4)
        refusal(fn, args, sing)
        check(getattr(native, ctr) == before, f"{binding} no count")
    finally:
        setattr(native, binding, orig)

spec = importlib.util.spec_from_file_location("_standalone_interpolation", ROOT / "narwhal3d/interpolate.py")
standalone = importlib.util.module_from_spec(spec)
spec.loader.exec_module(standalone)
edgepick = _load("narwhal3d.edgepick", "narwhal3d/edgepick.py")
crv_d = {"ctype": "nurbs", "degree": 2, "poles": PTS, "weights": [1.0, 1.0, 1.0], "knots": KNOTS}
check(standalone.basis_values(2, 0.5, 2, KNOTS) == [0.25, 0.5, 0.25]
      and edgepick.evaluate(crv_d, 0.0) == PTS[0] and edgepick.evaluate(crv_d, 1.0) == PTS[-1], "standalone/edgepick")

WAVE = [(0, 0, 0), (1, 2, 0), (3, -1, 0), (5, 3, 0), (8, 0, 0), (10, 2, 1)]
RING = [(0, 0, 0), (4, 1, 0), (7, 5, 1), (3, 9, 0), (-2, 6, 2), (-3, 2, 0)]
try:
    import rhino3dm as r3
    crv = interp.interpolate_curve(WAVE, 3, "Chord")
    check(crv is not None and crv.IsValid and crv.Degree == 3 and len(crv.Points) == len(WAVE), "open NURBS")
    us, dom = interp.parameters(WAVE, "Chord"), crv.Domain
    worst = max(math.dist((p.X, p.Y, p.Z), q) for u, q in zip(us, WAVE)
                for p in (crv.PointAt(dom.T0 + (dom.T1 - dom.T0) * u),))
    check(worst < 1e-9, f"open passes through ({worst:.2e})")
    cpc = r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(*p) for p in WAVE], 3)
    cworst = max(math.dist((p.X, p.Y, p.Z), q) for u, q in zip(us, WAVE)
                 for p in (cpc.PointAt(cpc.Domain.T0 + (cpc.Domain.T1 - cpc.Domain.T0) * u),))
    check(cworst > 0.1, f"CPC misses ({cworst:.4f})")

    for style in interp.KNOT_STYLES:
        cc = interp.interpolate_closed_curve(RING, style)
        cd, cus = cc.Domain, interp.closed_parameters(RING, style)
        cmax = max(math.dist(tuple(getattr(cc.PointAt(cd.T0 + (cd.T1 - cd.T0) * u), ax)
                                   for ax in "XYZ"), q) for u, q in zip(cus, RING))
        check(cc.IsClosed and cc.IsPeriodic and cc.Degree == 3 and cmax < 1e-9
              and cc.PointAtStart.DistanceTo(cc.PointAtEnd) < 1e-12, f"{style} closed")
        d0, d1 = cc.DerivativeAt(cd.T0, 2), cc.DerivativeAt(cd.T1, 2)
        for order in (1, 2):
            a, b = d0[order], d1[order]
            rel = a.DistanceTo(b) / max(1.0, math.sqrt(a.X**2 + a.Y**2 + a.Z**2))
            check(rel < 1e-7, f"{style} d{order} seam ({rel:.1e})")
    pc = r3.NurbsCurve.Create(True, 3, [r3.Point3d(*p) for p in RING])
    miss = max(min(pc.PointAt(pc.Domain.T0 + (pc.Domain.T1 - pc.Domain.T0) * i / 4000)
                   .DistanceTo(r3.Point3d(*q)) for i in range(4001)) for q in RING)
    check(miss > 0.1, f"periodic CPC misses ({miss:.3f})")
except ImportError:
    print("  .. rhino3dm unavailable; builder checks skipped")

try:
    import rhino3dm as r3
    from OCP.BRepAdaptor import BRepAdaptor_Surface
    from OCP.GeomAbs import GeomAbs_CurveType, GeomAbs_SurfaceType
    from OCP.TopAbs import TopAbs_ShapeEnum
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS

    bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
    sweep = _load("narwhal3d.sweep", "narwhal3d/sweep.py")

    def master_faces(shape):
        out, exp = [], TopExp_Explorer(shape, TopAbs_ShapeEnum.TopAbs_FACE)
        while exp.More():
            out.append(BRepAdaptor_Surface(TopoDS.Face(exp.Current())))
            exp.Next()
        return out

    R, r_sec = 10.0, 2.0
    arc = bridge.make_arc((R, 0, 0), (R * math.cos(math.pi / 4), R * math.sin(math.pi / 4), 0), (0, R, 0))
    circle = r3.NurbsCurve.CreateFromCircle(r3.Circle(r_sec))
    swept_m = bridge._kernel().master_of(sweep.sweep1(arc, circle))
    faces = master_faces(swept_m) if swept_m is not None else []
    rev = len(faces) == 1 and faces[0].GetType() == GeomAbs_SurfaceType.GeomAbs_SurfaceOfRevolution
    sec = faces[0].BasisCurve() if rev else None
    check(rev and sec is not None and sec.GetType() == GeomAbs_CurveType.GeomAbs_Circle
          and abs(sec.Circle().Radius() - r_sec) < 1e-12, "sweep1 arc SurfaceOfRevolution")

    torus_m = bridge._kernel().master_of(sweep.pipe(arc, r_sec, cap="None"))
    check(torus_m is not None, f"pipe arc analytic ({bridge.last_occt_decline()})")
    if torus_m is not None:
        tor = master_faces(torus_m)[0].Torus()
        check(bridge._occt().face_types(torus_m) == {"TORUS": 1}
              and abs(tor.MajorRadius() - R) < 1e-12 and abs(tor.MinorRadius() - r_sec) < 1e-12, "exact TORUS")

    straight = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 10)).ToNurbsCurve()
    cyl_f = master_faces(bridge._kernel().master_of(sweep.sweep1(straight, circle)))
    check(len(cyl_f) == 1 and cyl_f[0].GetType() == GeomAbs_SurfaceType.GeomAbs_Cylinder
          and abs(cyl_f[0].Cylinder().Radius() - r_sec) < 1e-12, "sweep1 straight cylinder")

    c1 = r3.NurbsCurve.CreateFromCircle(r3.Circle(5.0))
    c2 = r3.NurbsCurve.CreateFromCircle(r3.Circle(3.0))
    c2.Translate(r3.Vector3d(0, 0, 4))
    c3 = r3.NurbsCurve.CreateFromCircle(r3.Circle(6.0))
    c3.Translate(r3.Vector3d(0, 0, 9))
    lns = bridge.loft_brep([c1, c2, c3], style="Smooth").Faces[0].UnderlyingSurface().ToNurbsSurface()
    ldv = lns.Domain(1)
    min_r = min(math.hypot(p.X, p.Y) for b in range(201)
                for p in (lns.PointAt(lns.Domain(0).T0, ldv.T0 + (ldv.T1 - ldv.T0) * b / 200.0),))
    check(lns.Degree(1) >= 2 and min_r < 3.0 + 1e-6, "Smooth loft passes through r=3")
    try:
        bridge.loft_brep([c1, c2], style="Nonsense")
        check(False, "unknown loft style")
    except ValueError as err:
        check("Nonsense" in str(err) and all(s in str(err) for s in bridge.LOFT_STYLES), "unknown loft style refused")
except ImportError as err:
    print(f"  .. sweep regression skipped ({err})")

print(f"\n{checks - len(failures)}/{checks} checks passed")
if failures:
    print("FAILURES:", failures)
    sys.exit(1)
print("INTERPOLATION + SMOOTH SWEEP OK")
