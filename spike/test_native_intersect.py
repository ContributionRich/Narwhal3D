#!/usr/bin/env python3
"""Real-rhino3dm host smoke, adapter routing, refusal and qualification checks for intersect.

Direct NURBS/record C ABI safety, 64 KiB thread-stack recursion, and closed-form
intersection cases live in `native/pure_core/tests/curvex_host_cases.rs` and
`native/pure_core/src/curvex_polyline_cases.rs`. This trimmed host suite keeps
actual-SDK curve/Split/Trim parity smoke, adapter refusals, and `check_pure_core` probes.
"""
import importlib.util
import math
import os
from pathlib import Path
import platform
import sys
import types

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
LIBRARY = os.environ.setdefault("NARWHAL_PURE_CORE", str(
    ROOT / "native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so"))
sys.path.insert(0, str(ROOT / "scripts"))
import check_pure_core as gate  # noqa: E402

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name):
    spec = importlib.util.spec_from_file_location(f"narwhal3d.{name}", ROOT / "narwhal3d" / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    setattr(pkg, name, mod)
    spec.loader.exec_module(mod)
    return mod


load("units")
load("nurbs_data")
native = load("native_intersect")
ix = load("intersect")
P = r3.Point3d
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def cpc(points, degree=3):
    return r3.NurbsCurve.CreateControlPointCurve([P(*p) for p in points], degree)


def line_nurbs(p, q):
    return r3.LineCurve(P(*p), P(*q)).ToNurbsCurve()


def circle(c, r):
    return r3.Circle(P(*c), r).ToNurbsCurve()


def polyline(points):
    return r3.PolylineCurve([P(*p) for p in points])


def fields(hits):
    return [(h.point, h.t_a, h.t_b, h.overlap, h.t_a_end, h.t_b_end) for h in hits]


def xyz(p):
    return (p.X, p.Y, p.Z)


def python_only(fn, *args, **kw):
    real = ix._native_point_hits
    ix._native_point_hits = lambda *a: None
    try:
        return fn(*args, **kw)
    finally:
        ix._native_point_hits = real


def refused(probe, path):
    try:
        probe(Path(path))
    except ValueError:
        return True
    return False


# -- 1. Library probes (NURBS + record curve/curve qualification contracts) --
check(native.available(), f"pure-core library loads ({LIBRARY})")
LIBM = next((p for p in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(p)), None)
for label, probe, expected_id in (
    ("curve_hits", gate.probe_pure_core_curve_hits, gate.PURE_CORE_CURVE_HITS_IDENTITY),
    ("curve_record_hits", gate.probe_pure_core_curve_record_hits, gate.PURE_CORE_CURVE_RECORD_HITS_IDENTITY),
):
    check(Path(LIBRARY).is_file() and probe(Path(LIBRARY)) == expected_id, f"probe {label} matches pinned identity")
    check(refused(probe, ROOT / "no-such-library.so"), f"probe {label} refuses missing library")
    if sys.platform == "linux" and LIBM:
        check(refused(probe, LIBM), f"probe {label} refuses libm without export")

# -- 2. Real-rhino3dm NURBS parity smoke --
wave = cpc([(i, math.sin(i * 0.9) * 2, 0) for i in range(12)])
circ = circle((5, 0, 0), 2)
for label, a, b in (
    ("cubic x circle", wave, circ),
    ("circle x circle (rational)", circle((0, 0, 0), 5), circle((6, 1, 0), 4)),
    ("tangent line on circle", circle((0, 0, 0), 2), line_nurbs((-3, 2, 0), (3, 2, 0))),
    ("skew 3-D, no hit", cpc([(0, 0, 0), (1, 2, 1), (3, 1, 2), (4, 0, 3)]),
     cpc([(0, 0, 5), (1, 2, 6), (3, 1, 7), (4, 0, 8)])),
):
    before = native._native_calls
    got = fields(ix.curve_curve(a, b))
    want = fields(python_only(ix.curve_curve, a, b))
    check(native._native_calls > before and got == want, f"{label}: {len(got)} hits match Python")

# Overlap-first, self-intersection refusal, missing library fallback, Newton fixed-point witness.
over_a, over_b = line_nurbs((0, 0, 0), (4, 0, 0)), line_nurbs((1, 0, 0), (6, 0, 0))
before = native._native_calls
ov = ix.curve_curve(over_a, over_b)
check(native._native_calls == before and len(ov) == 1 and ov[0].overlap,
      "overlap found by Python overlap test before recursion")
try:
    ix.curve_curve(wave, wave)
    check(False, "self-intersection (a is b) must raise ValueError")
except ValueError:
    check(True, "self-intersection (a is b) refused")

os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "no-such-library.so")
try:
    before = native._native_calls
    check(native._native_calls == before
          and fields(ix.curve_curve(wave, circ)) == fields(python_only(ix.curve_curve, wave, circ)),
          "missing library falls back to Python recursion")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY

skew_a, skew_b = line_nurbs((0, 0, 0), (10, 0, 0)), line_nurbs((5, 1, 0), (5, 11, 0))
vel_calls = 0
real_vel = ix._velocity
def _counting_vel(c, t):
    global vel_calls
    vel_calls += 1
    return real_vel(c, t)
ix._velocity = _counting_vel
try:
    py_skew = []
    ix._subdivide(skew_a, skew_b, 2.0, 0, 40, py_skew)
    py_skew = [(h.point, h.t_a, h.t_b) for h in ix._dedupe(py_skew, 2.0)]
finally:
    ix._velocity = real_vel
check(len(py_skew) == 1 and native.point_hits(skew_a, skew_b, 2.0, 40) == py_skew and 0 < vel_calls <= 4,
      f"Newton fixed-point witness ({vel_calls} velocity evaluations)")

# -- 3. Platform gating & parity-failure contracts --
check(native.QUALIFIED_PLATFORMS == gate.PURE_CORE_CURVE_HITS_QUALIFIED_PLATFORMS,
      "NURBS qualified platforms match check_pure_core")
check(native.POLYLINE_QUALIFIED_PLATFORMS == gate.PURE_CORE_CURVE_RECORD_HITS_QUALIFIED_PLATFORMS,
      "polyline qualified platforms match check_pure_core")
unit_a, unit_b = line_nurbs((0, -1, 0), (0, 1, 0)), line_nurbs((-1, 0, 0), (1, 0, 0))
rect_g = polyline(((0, 0, 0), (4, 0, 0), (4, 2, 0), (0, 2, 0), (0, 0, 0)))
cross_g = line_nurbs((2, -1, 0), (2, 3, 0))
exp_rect_g = [((2.0, 0.0, 0.0), 0.5, 1.0), ((2.0, 2.0, 0.0), 2.5, 3.0)]
real_plat, real_mach = sys.platform, platform.machine
if real_plat in native.QUALIFIED_PLATFORMS:
    check(native.capability() == "qualified"
          and native.point_hits(unit_a, unit_b, 1e-6, 40) == [((0.0, 0.0, 0.0), 1.0, 1.0)],
          f"{real_plat} NURBS route qualified and answers")
try:
    sys.platform = "win32"
    native._signature = None
    check(native.capability().startswith("not qualified on win32")
          and native.point_hits(unit_a, unit_b, 1e-6, 40) is None,
          "win32 disables NURBS native route")
    for plat, mach in (("win32", "AMD64"), ("linux", "aarch64"), ("darwin", "arm64")):
        sys.platform, platform.machine = plat, (lambda m=mach: m)
        native._record_state = None
        check(native.polyline_capability().startswith(f"not qualified on {plat}/{mach}")
              and native.point_hits(rect_g, cross_g, 1e-6, 40) is None,
              f"{plat}/{mach} disables polyline record route")
finally:
    sys.platform, platform.machine = real_plat, real_mach
    native._signature = native._record_state = None

real_hits = native._python_hits
native._python_hits = lambda *a: [((x + 2.0 ** -40, y, z), ta, tb) for (x, y, z), ta, tb in real_hits(*a)]
try:
    native._record_state = None
    check(native.polyline_capability().endswith("polylines recurse in Python")
          and "differ" in native.polyline_capability()
          and native.point_hits(rect_g, cross_g, 1e-6, 40) is None,
          "SDK witness parity failure keeps Python recursion")
finally:
    native._python_hits = real_hits
    native._record_state = None

# -- 4. Polyline, LineCurve, PolyCurve, Split/Trim & routing smoke --
rect = polyline([(2, -1, 0), (9, -1, 0), (9, 1.5, 0), (2, 1.5, 0), (2, -1, 0)])
zig = polyline([(0, 0, 0), (3, 2, 0), (6, -1, 0), (10, 1, 0)])
cutter_line = r3.LineCurve(P(4.1, -5, 0), P(4.6, 5, 0))
pc = r3.PolyCurve()
pc.Append(r3.LineCurve(P(1, -3, 0), P(4, 3, 0)))
pc.Append(polyline([(4, 3, 0), (7, -2, 0), (10, 2, 0)]))
here = (sys.platform, platform.machine())
if here in native.POLYLINE_QUALIFIED_PLATFORMS:
    check(native.polyline_capability() == "qualified"
          and native.point_hits(rect_g, cross_g, 1e-6, 40) == exp_rect_g,
          f"{here} polyline route qualified and answers rectangle")
    for label, a, b in (("Rectangle x cubic", rect, wave), ("LineCurve x cubic", cutter_line, wave),
                        ("PolyCurve x cubic", pc, wave)):
        before = native._native_record_calls
        got = ix.curve_curve(a, b)
        check(native._native_record_calls - before == 1
              and fields(got) == fields(python_only(ix.curve_curve, a, b)) and bool(got),
              f"{label}: {len(got)} hits through record export match Python")
    pieces = ix.split_curve_by(wave, [rect, zig])
    ref_p = python_only(ix.split_curve_by, wave, [rect, zig])
    check(len(pieces) == len(ref_p) > 1
          and all(xyz(p.PointAtStart) == xyz(q.PointAtStart) and p.Domain.T1 == q.Domain.T1
                  for p, q in zip(pieces, ref_p)),
          f"Split cubic by Rectangle & Polyline: {len(pieces)} pieces match")
    kept = ix.trim_curve_by(rect, [wave], (5.5, -1, 0))
    ref_k = python_only(ix.trim_curve_by, rect, [wave], (5.5, -1, 0))
    check(len(kept) == len(ref_k) >= 1
          and all(p.Domain.T0 == q.Domain.T0 and p.Domain.T1 == q.Domain.T1
                  for p, q in zip(kept, ref_k)),
          f"Trim Rectangle by cubic: {len(kept)} pieces match")

brep_edge = r3.Brep.CreateFromCylinder(r3.Cylinder(r3.Circle(P(1, 0, 0), 3.0), 2.0), True, True).Edges[0]
check(native.point_hits(rect, brep_edge, 1e-6, 40) is None, "BrepEdge keeps Python recursion")
before_both = (native._native_calls, native._native_record_calls)
native.point_hits(wave, circ, 1e-6, 40)
check((native._native_calls - before_both[0], native._native_record_calls - before_both[1]) == (1, 0),
      "two NURBS curves take NURBS export, not record export")

# -- 5. All 12 adapter-level malformed-input refusals before ctypes --
broken = r3.NurbsCurve(3, False, 3, 4)
malformed = {
    "max_depth -1": native.point_hits(unit_a, unit_b, 1e-6, -1),
    "max_depth 65": native.point_hits(unit_a, unit_b, 1e-6, 65),
    "max_depth 2**70": native.point_hits(unit_a, unit_b, 1e-6, 2 ** 70),
    "max_depth 40.5": native.point_hits(unit_a, unit_b, 1e-6, 40.5),
    "max_depth '40'": native.point_hits(unit_a, unit_b, 1e-6, "40"),
    "max_depth None": native.point_hits(unit_a, unit_b, 1e-6, None),
    "tol NaN": native.point_hits(unit_a, unit_b, math.nan, 40),
    "tol inf": native.point_hits(unit_a, unit_b, math.inf, 40),
    "tol 'x'": native.point_hits(unit_a, unit_b, "x", 40),
    "tol None": native.point_hits(unit_a, unit_b, None, 40),
    "point not curve": native.point_hits(P(0, 0, 0), unit_b, 1e-6, 40),
    "invalid NurbsCurve": native.point_hits(broken, unit_b, 1e-6, 40),
}
check(all(v is None for v in malformed.values()),
      f"adapter refuses all {len(malformed)} malformed calls before ctypes")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
