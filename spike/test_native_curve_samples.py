#!/usr/bin/env python3
"""Uniform curve samples in Rust: the same points as the SDK's `PointAt`.

Run with the bundled runtime (it carries rhino3dm); the library defaults to the
gate's release build:
  NARWHAL_PURE_CORE=$PWD/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so \\
      tools/blender-patched/5.2/python/bin/python3.13 spike/test_native_curve_samples.py

Parity is exact: on a `NurbsCurve`, `bridge.sample_curve_xyz` returns the points
`PointAt` gives, bit for bit. Rust evaluates the curve with the Near snap's port
of openNURBS's `ON_NurbsCurve::Evaluate` (`native/pure_core/src/nearest.rs`) at the
parameters Python computes, `T0 + (T1 - T0) * i / n`, on the curve's own `Domain`.
A `LineCurve`, `PolylineCurve`, `PolyCurve`, `ArcCurve` and `BrepEdge` take their own Rust
routes, with the same bits; those routes' numeric tests are Rust
(native/pure_core/tests/line_samples_host_cases.rs and sample_witnesses.rs). There is no
`PointAt` route: any other curve, or a missing library, is refused by name.
"""
import importlib.util
import math
import os
import random
import sys
import time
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
    """The SDK's own PointAt at `sample`'s parameters (this test's reference)."""
    d = curve.Domain
    return [(p.X, p.Y, p.Z) for p in (curve.PointAt(d.T0 + (d.T1 - d.T0) * i / n)
                                      for i in range(n + 1))]


def cpc(points, degree=3):
    return r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(*p) for p in points], degree)


def rational():
    c = cpc([(0, 0, 0), (2, 6, 0), (7, 5, 2), (10, 0, 0)])
    c.Points[1] = r3.Point4d(2 * 3.0, 6 * 3.0, 0, 3.0)    # homogeneous, weight 3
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

check(len(native.sample(NURBS["circle"], 4)) == 5, f"the pure-core library samples ({LIBRARY})")

print("\n-- parity: native samples == PointAt, bit for bit --")
for name, curve in NURBS.items():
    results = [(n, native.sample(curve, n), python_samples(curve, n)) for n in (1, 2, 7, 48, 217)]
    differ = [n for n, got, want in results if got != want]
    check(not differ, f"{name}: {len(results)} sample counts, differing at {differ or 'none'}")
joined = polycurve()
before = native._native_polycurve_sample_calls
check(bridge.sample_curve_xyz(joined, 12) == python_samples(joined, 12)
      and native._native_polycurve_sample_calls == before + 1,
      "poly curve: PointAt's bits, through Rust")
for name, curve in POLYLINES.items():
    before = native._native_polyline_sample_calls
    check(type(curve) is r3.PolylineCurve
          and bridge.sample_curve_xyz(curve, 12) == python_samples(curve, 12)
          and native._native_polyline_sample_calls == before + 1,
          f"{name}: PointAt's bits, through Rust")
seg = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 3, 1))
before = native._native_line_calls
check(bridge.sample_curve_xyz(seg, 12) == python_samples(seg, 12)
      and native._native_line_calls == before + 1,
      "LineCurve: PointAt's bits, through Rust")
arc = r3.ArcCurve.CreateFromArc(r3.Arc(r3.Point3d(0, 0, 0), r3.Point3d(3, 4, 2), r3.Point3d(7, 1, -1)))
before = native._native_arc_sample_calls
check(bridge.sample_curve_xyz(arc, 12) == python_samples(arc, 12)
      and native._native_arc_sample_calls == before + 1,
      "ArcCurve: PointAt's bits, through Rust")

print("\n-- BrepEdge: sampled from its Brep's record, PointAt's points --")


def agrees(got, want, ulps=8):
    """Within `ulps` units in the last place of the largest coordinate. A circular edge's sine
    and cosine are correctly rounded in Rust (native/pure_core/tests/fixtures/PORTABLE_MATH.md)
    and the host C library's in rhino3dm, whose last bit differs by platform."""
    tol = ulps * math.ulp(max(abs(c) for p in want for c in p))
    return len(got) == len(want) and all(abs(a - b) <= tol for p, q in zip(got, want)
                                         for a, b in zip(p, q))


P = r3.Point3d
cylinder = r3.Cylinder(r3.Circle(2.5), 4.0).ToBrep(True, True)
box = r3.Brep.CreateFromBoundingBox(r3.BoundingBox(P(-1, -2, -3), P(4, 5, 6)))
sphere = r3.Sphere(P(1, 2, 3), 1.75).ToBrep()
edges = differ = 0
before = native._native_edge_sample_calls
for brep in (cylinder, box, sphere):
    owner = native.BrepRecord(brep)
    for edge in brep.Edges:
        for n in (1, 7, 64):
            edges += 1
            differ += not agrees(native.sample(edge, n, owner), python_samples(edge, n))
check(edges and not differ and native._native_edge_sample_calls == before + edges,
      f"{edges} edge samples of a cylinder, a box and a sphere: {differ} differ from PointAt")

print("\n-- what Rust does not sample is refused by name --")


def refused(fn):
    try:
        fn()
    except (native.NativeNearestError, native.NearestInputError) as exc:
        return str(exc).startswith("display sampling refused")
    return False


check(refused(lambda: native.sample(cylinder.Edges[0], 8)),
      "a BrepEdge without its Brep's record is refused by name")
check(refused(lambda: native.sample(object(), 4)),
      "an object of a class Rust does not sample is refused by name")
check(all(refused(lambda: native.sample(seg, n))
          for n in (0, -3, native.SAMPLE_MAX_INTERVALS + 1)),
      "a sample count outside 1..SAMPLE_MAX_INTERVALS is refused by name")
for wide in (r3.LineCurve(P(0, 0, 0), P(2, 4, 8)),
             r3.PolylineCurve([P(0, 0, 0), P(2, 4, 8), P(3, 1, 0)]), polycurve()):
    wide.Domain = r3.Interval(-1e308, 1e308)
    check(refused(lambda: bridge.sample_curve_xyz(wide, 4))
          and bridge.curve_snap_target(wide, name="c") is None,
          f"{type(wide).__name__} on an overflowing domain: refused by name, no snap target")

print("\n-- random curves: degrees 1-5, rational, multiple knots, shifted domains --")


def random_curve(r):
    degree = r.randint(1, 5)
    count = r.randint(degree + 1, degree + 9)
    is_rational = r.random() < 0.5
    curve = r3.NurbsCurve(3, is_rational, degree + 1, count)
    for i in range(count):
        x, y, z = (r.uniform(-10, 10) for _ in range(3))
        w = r.uniform(0.2, 4.0) if is_rational else 1.0
        curve.Points[i] = r3.Point4d(x * w, y * w, z * w, w)
    t0 = r.choice((0.0, -3.7, 12.25, r.uniform(-50, 50)))
    t1 = t0 + r.choice((1.0, 10.0, r.uniform(0.01, 80)))
    interior = sorted(r.uniform(t0, t1) for _ in range(count - degree - 1))
    for i in range(1, len(interior)):          # some knots doubled or tripled
        if r.random() < 0.25:
            interior[i] = interior[i - 1]
    knots = [t0] * degree + interior + [t1] * degree
    for i, k in enumerate(knots):
        curve.Knots[i] = k
    return curve


rng = random.Random(20261108)
curves = total = differ = rationals = 0
for _ in range(150):
    curve = random_curve(rng)
    if not curve.IsValid:
        continue
    curves += 1
    rationals += curve.IsRational
    for n in (rng.randint(1, 9), rng.randint(10, 300)):
        got, want = native.sample(curve, n), python_samples(curve, n)
        total += len(want)
        differ += got != want
check(curves > 100 and rationals > 30 and total > 10_000 and differ == 0,
      f"{total} points on {curves} random curves ({rationals} rational): {differ} sample lists differ")

print("\n-- callers take the Rust route; without the library they refuse by name --")
curve = NURBS["InterpCrv, 10 points"]
before = native._native_sample_calls
got = bridge.sample_curve_xyz(curve, 40)
check(native._native_sample_calls == before + 1 and got == python_samples(curve, 40),
      "sample_curve_xyz routes a NurbsCurve through Rust")
native_preview = sys.modules.get("narwhal3d.native_preview") or load("native_preview")
args = [(0.0, 0.0, 0.0), (3.0, 2.0, 0.0), (6.0, -1.0, 0.5)]
before, before_preview = native._native_sample_calls, native_preview._native_calls
rows = preview.preview_interpcrv(args, (9.0, 1.0, 0.0), None)
built = bridge.make_interpolated_curve(args + [(9.0, 1.0, 0.0)], degree=3)
check(native._native_sample_calls == before and native_preview._native_calls == before_preview + 1
      and rows == [python_samples(built, 72)],
      "the InterpCrv preview samples via native_preview without SDK curve creation, matching PointAt points")


def snap_fields(target):
    return (target.points, target.vertices, target.knots, target.center, target.closed,
            target.name)


def python_snap_target(curve, samples=bridge.SNAP_SAMPLES):
    """`curve_snap_target` on the SDK's own PointAt samples (this test's reference)."""
    real = native.sample
    native.sample = lambda curve, n, brep=None: python_samples(curve, n)
    try:
        return bridge.curve_snap_target(curve, name="c", samples=samples)
    finally:
        native.sample = real


snap_curves = [NURBS[name] for name in sorted(NURBS)]
snap_curves += [c for c in (random_curve(random.Random(seed)) for seed in range(40)) if c.IsValid]
before = native._native_sample_calls
targets = [bridge.curve_snap_target(c, name="c") for c in snap_curves]
mismatched = sum(t is None or snap_fields(t) != snap_fields(python_snap_target(c))
                 for c, t in zip(snap_curves, targets))
check(native._native_sample_calls == before + len(snap_curves) and mismatched == 0,
      f"curve_snap_target samples {len(snap_curves)} NurbsCurves in Rust: "
      f"{mismatched} targets differ from the PointAt samples")
line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(4, 1, 0))
before = native._native_sample_calls
line_target = bridge.curve_snap_target(line, name="c")
check(native._native_sample_calls == before and line_target is not None
      and snap_fields(line_target) == snap_fields(python_snap_target(line)),
      "a LineCurve's snap target is the PointAt target (never the NURBS route)")
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    before = native._native_sample_calls
    try:
        bridge.sample_curve_xyz(curve, 40)
        missing = "answered"
    except native.NativeNearestError as exc:
        missing = str(exc)
    check(native._native_sample_calls == before
          and missing.startswith("required curve sample library missing"),
          f"without the library sample_curve_xyz refuses by name ({missing[:60]})")
    try:
        bridge.curve_snap_target(curve, name="c")
        missing = "answered"
    except native.NativeNearestError as exc:
        missing = str(exc)
    check(native._native_sample_calls == before
          and missing.startswith("required curve sample library missing"),
          "without the library curve_snap_target refuses by name too (it never calls PointAt)")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY

print("\n-- per-call timing (best of 5) --")


def best(fn, reps):
    out = math.inf
    for _ in range(5):
        start = time.perf_counter()
        for _ in range(reps):
            fn()
        out = min(out, (time.perf_counter() - start) / reps)
    return out


for name, n in (("InterpCrv, 3 points", 48), ("InterpCrv, 10 points", 216),
                ("InterpCrv, 24 points", 552), ("circle", 48)):
    curve = NURBS[name]
    rust = best(lambda: bridge.sample_curve_xyz(curve, n), 50)
    python = best(lambda: python_samples(curve, n), 10)
    print(f"  {name}, {n + 1} samples: python {python * 1e6:8.1f} us, rust {rust * 1e6:7.1f} us "
          f"({python / rust:.1f}x)")

for name in ("InterpCrv, 10 points", "circle"):
    curve = NURBS[name]
    rust = best(lambda: bridge.curve_snap_target(curve), 50)
    python = best(lambda: python_snap_target(curve), 10)
    print(f"  curve_snap_target, {name}: python {python * 1e6:8.1f} us, rust {rust * 1e6:7.1f} us "
          f"({python / rust:.1f}x)")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
