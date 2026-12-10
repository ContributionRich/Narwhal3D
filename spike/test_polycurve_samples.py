#!/usr/bin/env python3
"""Host-adapter PolyCurve sampling contract (C-ABI corpus/refusals live in line_samples_host_cases.rs)."""
import importlib.util
import math
import os
import platform
import struct
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(
    ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu", "release",
    "libnarwhal_pure_core.so"))
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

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


for name in ("nurbs_data", "native_nearest", "osnap"):
    load(name)
native_nearest = sys.modules["narwhal3d.native_nearest"]
bridge = load("bridge")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def point_at_samples(curve, n):
    d = curve.Domain
    t0, span = d.T0, d.T1 - d.T0
    return [(p.X, p.Y, p.Z) for p in (curve.PointAt(t0 + span * i / n) for i in range(n + 1))]


def packed(points):
    return b"".join(struct.pack("<3d", *p) for p in points)


P = r3.Point3d


def joined_sample():
    pc = r3.PolyCurve()
    pc.Append(r3.LineCurve(P(0, 0, 0), P(10, 0, 0)))
    pc.Append(r3.PolylineCurve([P(10, 0, 0), P(15, 3, 0), P(20, 0, 0), P(25, 4, 0)]))
    pc.Append(r3.NurbsCurve.CreateControlPointCurve(
        [P(25, 4, 0), P(30, 8, 0), P(35, 0, 0), P(40, 5, 0)], 3))
    return pc


joined = joined_sample()
here = (sys.platform, platform.machine())
qualified = (here in native_nearest.POLYCURVE_SAMPLES_QUALIFIED_PLATFORMS
             and native_nearest.polycurve_sample_capability() == "qualified")
check(native_nearest.POLYCURVE_SAMPLES_QUALIFIED_PLATFORMS
      == gate.PURE_CORE_POLYCURVE_SAMPLES_QUALIFIED_PLATFORMS,
      "the runtime platform set equals the qualification record in check_pure_core")

if qualified:
    keys = ["a", "b", "c"]
    pieces = [r3.LineCurve(P(0, 0, 0), P(10, 0.3, 0)),
              r3.NurbsCurve.CreateControlPointCurve([P(10, 0.3, 0), P(13, 6, 1), P(17, -2, 0),
                                                     P(21, 1.7, 0)], 3),
              r3.LineCurve(P(21, 1.7, 0), P(0, 0, 0))]
    made = bridge.join_curves(list(zip(keys, pieces)), 1e-3)
    real_join = made[0][1] if made else None
    check(type(real_join) is r3.PolyCurve
          and packed(native_nearest.sample(real_join, 128))
          == packed(point_at_samples(real_join, 128)),
          f"a closed curve made by bridge.join_curves ({type(real_join).__name__}): PointAt's bits")
    trace = load("trace_picture")
    loop = trace.bezier_loop(r3, [(math.cos(k * 0.4) * 3.7, math.sin(k * 0.4) * 2.1, 0.0)
                                  for k in range(13)])
    check(packed(native_nearest.sample(loop, 128)) == packed(point_at_samples(loop, 128)),
          f"a Trace Picture loop of {loop.SegmentCount} cubic Beziers: PointAt's bits")

others = {
    "LineCurve": r3.LineCurve(P(0, 0, 0), P(1, 1, 0)),
    "PolylineCurve": r3.PolylineCurve([P(0, 0, 0), P(1, 1, 0), P(2, 0, 0)]),
    "circle": r3.Circle(P(0, 0, 0), 2.0).ToNurbsCurve(),
}
before = native_nearest._native_polycurve_sample_calls
for c in others.values():
    native_nearest.sample(c, 16)
check(native_nearest._native_polycurve_sample_calls == before,
      f"{', '.join(others)}: never the polycurve route")
check(native_nearest.sample(joined, 0) is None and native_nearest.sample(joined, -3) is None,
      "a sample count below 1: None")


def chain(spans):
    pc = r3.PolyCurve()
    for i in range(spans):
        pc.Append(r3.NurbsCurve.CreateControlPointCurve(
            [P(3 * i, 0, 0), P(3 * i + 1, 1, 0), P(3 * i + 2, -1, 0), P(3 * i + 3, 0, 0)], 3))
    return pc


bound = 9 // native_nearest.POLYCURVE_SAMPLES_PER_SPAN
at_bound, over = chain(bound), chain(bound + 1)
before = native_nearest._native_polycurve_sample_calls
routed = native_nearest.sample(at_bound, 8)
check(at_bound.SpanCount == bound and (routed is not None) == qualified
      and native_nearest.sample(over, 8) is None
      and native_nearest._native_polycurve_sample_calls - before == int(qualified),
      f"{bound} spans for 9 samples routes; {bound + 1} keeps PointAt")


def fields(target):
    return (packed(target.points), packed(target.vertices), target.knots, target.center,
            target.closed, target.name)


real = native_nearest._polycurve_samples
calls = {"n": 0}


def counting(curve, n):
    calls["n"] += 1
    got = real(curve, n)
    calls["routed"] = got is not None
    return got


def point_at_target(curve):
    native_nearest._polycurve_samples = lambda curve, n: None
    try:
        return bridge.curve_snap_target(curve, name="p")
    finally:
        native_nearest._polycurve_samples = counting


native_nearest._polycurve_samples = counting
try:
    target = bridge.curve_snap_target(joined, name="p")
    check(calls["n"] == 1 and calls.get("routed") == qualified
          and fields(target) == fields(point_at_target(joined)),
          f"a joined curve's target equals the PointAt target ({'routed' if qualified else 'not routed'})")
    split = joined.Split(13.7)[1]
    calls["n"] = 0
    check(type(split) is r3.PolyCurve
          and fields(bridge.curve_snap_target(split, name="p")) == fields(point_at_target(split))
          and calls["n"] == 1 and calls.get("routed") == qualified,
          "a split joined curve (trimmed first segment): the same target")
finally:
    native_nearest._polycurve_samples = real

real_platform, real_machine = sys.platform, platform.machine
off = False
try:
    verdicts = {}
    for plat, machine in (("linux", "x86_64"), ("linux", "aarch64"), ("darwin", "arm64"),
                          ("darwin", "x86_64"), ("win32", "AMD64")):
        sys.platform, platform.machine = plat, (lambda m=machine: m)
        native_nearest._polycurve_sample_state = None
        verdicts[(plat, machine)] = native_nearest.polycurve_sample_capability() == "qualified"
        if plat == "linux" and machine == "aarch64":
            off = (native_nearest.sample(joined, 128) is None
                   and fields(bridge.curve_snap_target(joined, name="p"))
                   == fields(point_at_target(joined)))
finally:
    sys.platform, platform.machine = real_platform, real_machine
    native_nearest._polycurve_sample_state = None
check(off, "on Linux aarch64 samples answers None and the target is unchanged")
check(verdicts == {("linux", "x86_64"): True, ("linux", "aarch64"): False,
                   ("darwin", "arm64"): False, ("darwin", "x86_64"): False,
                   ("win32", "AMD64"): False},
      f"the gate qualifies only Linux x86-64: {verdicts}")

print("\n-- the runtime SDK witness parity is retired --")
check(not any(hasattr(native_nearest, name) for name in
              ("_point_at_samples", "_polycurve_sample_witnesses", "_polycurve_sample_parity")),
      "witness polycurves and their SDK PointAt bits are frozen in sample_witnesses.rs")

for t0, t1 in ((-1e308, 1e308), (0.0, 1e308)):
    wide = joined_sample()
    wide.Domain = r3.Interval(t0, t1)
    check(wide.Domain.T0 == t0 and wide.Domain.T1 == t1
          and native_nearest.sample(wide, 4) is None
          and packed(bridge.sample_curve_xyz(wide, 4)) == packed(point_at_samples(wide, 4)),
          f"finite domain {t0}, {t1} refuses native arithmetic and preserves SDK bits")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
