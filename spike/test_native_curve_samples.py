#!/usr/bin/env python3
"""Host-adapter uniform curve sampling contract (3,048-case corpus lives in nurbs_golden.rs)."""
import importlib.util
import math
import os
import random
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIBRARY = os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(
    ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu", "release",
    "libnarwhal_pure_core.so"))
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg


def load(name):
    spec = importlib.util.spec_from_file_location(
        f"narwhal3d.{name}", os.path.join(ROOT, "narwhal3d", f"{name}.py"))
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    setattr(pkg, name, module)
    spec.loader.exec_module(module)
    return module


native = load("native_nearest")
interp = load("interpolate")
bridge = load("bridge")
preview = load("preview")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def python_samples(curve, n):
    return [(p.X, p.Y, p.Z) for p in bridge.sample_curve(curve, n)]


def cpc(points, degree=3):
    return r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(*p) for p in points], degree)


def rational():
    c = cpc([(0, 0, 0), (2, 6, 0), (7, 5, 2), (10, 0, 0)])
    c.Points[1] = r3.Point4d(2 * 3.0, 6 * 3.0, 0, 3.0)
    c.Points[2] = r3.Point4d(7 * 0.4, 5 * 0.4, 2 * 0.4, 0.4)
    return c


def polycurve():
    pc = r3.PolyCurve()
    pc.Append(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 0, 0)))
    pc.Append(cpc([(4, 0, 0), (5, -3, 1), (8, -1, 0), (10, 2, 0)]))
    return pc


def through(n, seed):
    r = random.Random(seed)
    return [(i * 2.0 + r.uniform(-0.7, 0.7), r.uniform(-4, 4), r.uniform(-1, 1)) for i in range(n)]


NURBS = {
    "circle": r3.Circle(r3.Point3d(1, 2, 0), 5.0).ToNurbsCurve(),
    "tilted arc": r3.Arc(r3.Point3d(0, 0, 0), r3.Point3d(3, 4, 2), r3.Point3d(7, 1, -1)).ToNurbsCurve(),
    "open cubic, 4 points": cpc([(0, 0, 0), (3, 5, 0), (6, -2, 1), (10, 3, 0)]),
    "open cubic, 40 points": cpc([(i * 0.5, math.sin(i * 0.4) * 3, math.cos(i * 0.3)) for i in range(40)]),
    "open quadratic": cpc([(0, 0, 0), (2, 4, 0), (5, -1, 0), (8, 3, 2), (11, 0, 0)], 2),
    "rational cubic": rational(),
    "InterpCrv, 3 points": interp.interpolate_curve(through(3, 1)),
    "InterpCrv, 10 points": interp.interpolate_curve(through(10, 2)),
    "InterpCrv, 24 points": interp.interpolate_curve(through(24, 3)),
    "closed InterpCrv": interp.interpolate_closed_curve(
        [(5 * math.cos(k), 4 * math.sin(k), 0.0) for k in (0.0, 1.1, 2.0, 3.3, 4.1, 5.2)]),
}
POLYLINES = {
    "polyline curve": r3.PolylineCurve([r3.Point3d(0, 0, 0), r3.Point3d(3, 4, 0), r3.Point3d(6, 0, 0)]),
    "degree-1 control curve (a PolylineCurve)": cpc([(0, 0, 0), (2, 4, 0), (5, -1, 0)], 1),
}

check(native.sample(NURBS["circle"], 4) is not None, f"the pure-core library samples ({LIBRARY})")

for name, curve in NURBS.items():
    results = [(n, native.sample(curve, n), python_samples(curve, n)) for n in (1, 7, 48)]
    differ = [n for n, got, want in results if got != want]
    check(not differ, f"{name}: {len(results)} sample counts, differing at {differ or 'none'}")

joined = polycurve()
check(bridge.sample_curve_xyz(joined, 12) == python_samples(joined, 12)
      and (native.sample(joined, 12) is not None)
      == (native.polycurve_sample_capability() == "qualified"),
      f"poly curve: sample_curve's bits ({native.polycurve_sample_capability()})")
for name, curve in POLYLINES.items():
    check(type(curve) is r3.PolylineCurve
          and bridge.sample_curve_xyz(curve, 12) == python_samples(curve, 12)
          and (native.sample(curve, 12) is not None)
          == (native.polyline_sample_capability() == "qualified"),
          f"{name}: sample_curve's bits ({native.polyline_sample_capability()})")
seg = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 3, 1))
check(bridge.sample_curve_xyz(seg, 12) == python_samples(seg, 12)
      and (native.sample(seg, 12) is not None) == (native.line_capability() == "qualified"),
      f"LineCurve: sample_curve's bits ({native.line_capability()})")

curve = NURBS["InterpCrv, 10 points"]
before = native._native_sample_calls
got = bridge.sample_curve_xyz(curve, 40)
check(native._native_sample_calls == before + 1 and got == python_samples(curve, 40),
      "sample_curve_xyz routes a NurbsCurve through Rust")
args = [(0.0, 0.0, 0.0), (3.0, 2.0, 0.0), (6.0, -1.0, 0.5)]
before = native._native_sample_calls
rows = preview.preview_interpcrv(args, (9.0, 1.0, 0.0), None)
built = bridge.make_interpolated_curve(args + [(9.0, 1.0, 0.0)], degree=3)
check(native._native_sample_calls == before + 1 and rows == [python_samples(built, 72)],
      "the InterpCrv preview samples its curve in Rust")


def snap_fields(target):
    return (target.points, target.vertices, target.knots, target.center, target.closed,
            target.name)


def python_snap_target(curve, samples=bridge.SNAP_SAMPLES):
    real = native.sample
    native.sample = lambda curve, n: None
    try:
        return bridge.curve_snap_target(curve, name="c", samples=samples)
    finally:
        native.sample = real


snap_curves = [NURBS[name] for name in sorted(NURBS)]
before = native._native_sample_calls
targets = [bridge.curve_snap_target(c, name="c") for c in snap_curves]
mismatched = sum(t is None or snap_fields(t) != snap_fields(python_snap_target(c))
                 for c, t in zip(snap_curves, targets))
check(native._native_sample_calls == before + len(snap_curves) and mismatched == 0,
      f"curve_snap_target samples {len(snap_curves)} NurbsCurves in Rust: {mismatched} differ")
line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 1, 0))
before = native._native_sample_calls
line_target = bridge.curve_snap_target(line, name="c")
check(native._native_sample_calls == before and line_target is not None
      and snap_fields(line_target) == snap_fields(python_snap_target(line)),
      "a LineCurve's snap target is the PointAt target (never the NURBS route)")

os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    before = native._native_sample_calls
    fallback = bridge.sample_curve_xyz(curve, 40)
    check(native._native_sample_calls == before and fallback == got,
          "without the library sample_curve answers, with the same points")
    fallback_target = bridge.curve_snap_target(curve, name="c")
    check(native._native_sample_calls == before and fallback_target is not None
          and snap_fields(fallback_target) == snap_fields(python_snap_target(curve)),
          "without the library curve_snap_target samples with PointAt, the same target")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
