#!/usr/bin/env python3
"""Host-adapter LineCurve sampling contract (C-ABI corpus/refusals live in line_samples_host_cases.rs)."""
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


for name in ("native_nearest", "osnap"):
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


here = (sys.platform, platform.machine())
qualified = (here in native_nearest.LINE_QUALIFIED_PLATFORMS
             and native_nearest.line_capability() == "qualified")
check(native_nearest.LINE_QUALIFIED_PLATFORMS == gate.PURE_CORE_LINE_SAMPLES_QUALIFIED_PLATFORMS,
      "the runtime platform set equals the qualification record in check_pure_core")

if qualified:
    smoke = [
        (r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(2, 4, 8)), 4),
        (r3.LineCurve(r3.Point3d(-1e-6, -0.0, 3.5), r3.Point3d(1e6, 0.0, -7.25)), 64),
    ]
    smoke[1][0].Domain = r3.Interval(-3.7, 9.2)
    differ = sum(
        (got := native_nearest.sample(c, n)) is None or packed(got) != packed(point_at_samples(c, n))
        for c, n in smoke
    )
    check(differ == 0, "real rhino3dm LineCurve host parity smoke matches PointAt bits")
    neg = r3.LineCurve(r3.Point3d(21746754.257355727, 0.0, 568173071.4154744),
                       r3.Point3d(953038915.070224, -0.0, 468194674.0347103))
    neg.Domain = r3.Interval(0.0, 936643351.9404957)
    check(packed(native_nearest.sample(neg, 3)) == packed(point_at_samples(neg, 3))
          and math.copysign(1.0, native_nearest.sample(neg, 3)[3][1]) == -1.0,
          "a -0.0 end coordinate past T1 by one ulp keeps PointAt's -0.0")

others = {
    "degree-1 NurbsCurve": r3.NurbsCurve.Create(False, 1, [r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 0)]),
    "PolylineCurve": r3.PolylineCurve([r3.Point3d(0, 0, 0), r3.Point3d(1, 0, 0), r3.Point3d(1, 1, 0)]),
    "circle": r3.Circle(r3.Point3d(0, 0, 0), 2.0).ToNurbsCurve(),
}
before = native_nearest._native_line_calls
for c in others.values():
    native_nearest.sample(c, 16)
check(native_nearest._native_line_calls == before,
      f"{', '.join(others)}: never the line route")
line = r3.LineCurve(r3.Point3d(1, 2, 3), r3.Point3d(-4, 5, 0.5))
check(native_nearest.sample(line, 0) is None and native_nearest.sample(line, -3) is None,
      "a sample count below 1: None")


def fields(target):
    return (packed(target.points), packed(target.vertices), target.knots, target.center,
            target.closed, target.name)


real = native_nearest._line_samples
calls = {"n": 0}


def counting(curve, n):
    calls["n"] += 1
    got = real(curve, n)
    calls["routed"] = got is not None
    return got


def point_at_target(curve):
    native_nearest._line_samples = lambda curve, n: None
    try:
        return bridge.curve_snap_target(curve, name="l")
    finally:
        native_nearest._line_samples = counting


native_nearest._line_samples = counting
try:
    target = bridge.curve_snap_target(line, name="l")
    check(calls["n"] == 1 and calls.get("routed") == qualified
          and fields(target) == fields(point_at_target(line)),
          f"the line's target equals the PointAt target ({'routed' if qualified else 'not routed'})")
finally:
    native_nearest._line_samples = real

real_platform, real_machine = sys.platform, platform.machine
off = False
try:
    verdicts = {}
    for plat, machine in (("linux", "x86_64"), ("linux", "aarch64"), ("darwin", "arm64"),
                          ("darwin", "x86_64"), ("win32", "AMD64")):
        sys.platform, platform.machine = plat, (lambda m=machine: m)
        native_nearest._line_state = None
        verdicts[(plat, machine)] = native_nearest.line_capability() == "qualified"
        if plat == "linux" and machine == "aarch64":
            off = (native_nearest.sample(line, 128) is None
                   and fields(bridge.curve_snap_target(line, name="l")) == fields(point_at_target(line)))
finally:
    sys.platform, platform.machine = real_platform, real_machine
    native_nearest._line_state = None
check(off, "on Linux aarch64 samples answers None and the target is unchanged")
check(verdicts == {("linux", "x86_64"): True, ("linux", "aarch64"): False,
                   ("darwin", "arm64"): False, ("darwin", "x86_64"): False,
                   ("win32", "AMD64"): False},
      f"the gate qualifies only Linux x86-64: {verdicts}")

print("\n-- the runtime SDK witness parity is retired --")
check(not any(hasattr(native_nearest, name) for name in
              ("_point_at_samples", "_line_witness_curves", "_line_parity", "_LINE_WITNESSES")),
      "witness lines and their SDK PointAt bits are frozen in sample_witnesses.rs")

for t0, t1 in ((-1e308, 1e308), (0.0, 1e308)):
    overflow_line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(2, 4, 8))
    overflow_line.Domain = r3.Interval(t0, t1)
    check(overflow_line.Domain.T0 == t0 and overflow_line.Domain.T1 == t1
          and native_nearest.sample(overflow_line, 4) is None
          and packed(bridge.sample_curve_xyz(overflow_line, 4))
              == packed(point_at_samples(overflow_line, 4)),
          f"finite domain {t0}, {t1} refuses native arithmetic and preserves SDK bits")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
