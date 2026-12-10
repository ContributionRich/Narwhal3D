#!/usr/bin/env python3
"""Host-adapter PolylineCurve sampling contract (C-ABI corpus/refusals live in line_samples_host_cases.rs)."""
import importlib.util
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
rect = r3.PolylineCurve([P(0, 0, 0), P(3.1, 0, 0), P(3.1, 2.2, 0), P(0, 2.2, 0), P(0, 0, 0)])
here = (sys.platform, platform.machine())
qualified = (here in native_nearest.POLYLINE_SAMPLES_QUALIFIED_PLATFORMS
             and native_nearest.polyline_sample_capability() == "qualified")
check(native_nearest.POLYLINE_SAMPLES_QUALIFIED_PLATFORMS
      == gate.PURE_CORE_POLYLINE_SAMPLES_QUALIFIED_PLATFORMS,
      "the runtime platform set equals the qualification record in check_pure_core")

if qualified:
    check(packed(native_nearest.sample(rect, 8)) == packed(point_at_samples(rect, 8)),
          "real rhino3dm Rectangle matches PointAt bits")
    h = float.fromhex
    past = r3.PolylineCurve([P(h(x), h(y), -0.0) for x, y in (
        ("0x1.3a1f8e0c6b1d2p+2", "-0x1.f02a7c3b1e5d4p+1"), ("-0x1.6c0d2e9a4f3b8p+0", "0x1.2b7e1c5a9d3f6p+3"),
        ("0x1.d4e6a2b8c0f17p+1", "0x1.0c3a5e7f9b2d4p-2"), ("-0x1.84b2d6f0a3c5ep+2", "-0x0.0p+0"))])
    past.Domain = r3.Interval(h("-0x1.f0e85cf904712p+5"), h("0x1.c4aaeac932a47p+8"))
    d = past.Domain
    check(d.T0 + (d.T1 - d.T0) * 128 / 128 > d.T1
          and packed(native_nearest.sample(past, 128)) == packed(point_at_samples(past, 128)),
          "a last parameter one ulp past T1 extrapolates the last segment, as PointAt does")
    dup = r3.PolylineCurve([P(0.1, 0.2, 0.3), P(0.1, 0.2, 0.3), P(1.7, -2.9, 0.3)])
    check(not dup.IsValid
          and packed(native_nearest.sample(dup, 9)) == packed(point_at_samples(dup, 9)),
          "a polyline with a repeated point (IsValid false) evaluates as PointAt does")

others = {
    "LineCurve": r3.LineCurve(P(0, 0, 0), P(1, 1, 0)),
    "degree-1 NurbsCurve": r3.NurbsCurve.Create(False, 1, [P(0, 0, 0), P(1, 1, 0)]),
    "circle": r3.Circle(P(0, 0, 0), 2.0).ToNurbsCurve(),
}
before = native_nearest._native_polyline_sample_calls
for c in others.values():
    native_nearest.sample(c, 16)
check(native_nearest._native_polyline_sample_calls == before,
      f"{', '.join(others)}: never the polyline route")
check(native_nearest.sample(rect, 0) is None and native_nearest.sample(rect, -3) is None,
      "a sample count below 1: None")
bound = native_nearest.POLYLINE_SAMPLES_POINTS_PER_SAMPLE * (8 + 1)
at_bound = r3.PolylineCurve([P(i * 0.25, (i % 5) * 0.1, 0.0) for i in range(bound)])
over = r3.PolylineCurve([P(i * 0.25, (i % 5) * 0.1, 0.0) for i in range(bound + 1)])
before = native_nearest._native_polyline_sample_calls
routed = native_nearest.sample(at_bound, 8)
check((routed is not None) == qualified and native_nearest.sample(over, 8) is None
      and native_nearest._native_polyline_sample_calls - before == int(qualified),
      f"{bound} points for 9 samples routes; {bound + 1} keeps PointAt")


def fields(target):
    return (packed(target.points), packed(target.vertices), target.knots, target.center,
            target.closed, target.name)


real = native_nearest._polyline_samples
calls = {"n": 0}


def counting(curve, n):
    calls["n"] += 1
    got = real(curve, n)
    calls["routed"] = got is not None
    return got


def point_at_target(curve):
    native_nearest._polyline_samples = lambda curve, n: None
    try:
        return bridge.curve_snap_target(curve, name="p")
    finally:
        native_nearest._polyline_samples = counting


native_nearest._polyline_samples = counting
try:
    target = bridge.curve_snap_target(rect, name="p")
    check(calls["n"] == 1 and calls.get("routed") == qualified
          and fields(target) == fields(point_at_target(rect)),
          f"a Rectangle's target equals the PointAt target ({'routed' if qualified else 'not routed'})")
    split = rect.Split(1.37)[1]
    calls["n"] = 0
    check(fields(bridge.curve_snap_target(split, name="p")) == fields(point_at_target(split))
          and calls["n"] == 1 and calls.get("routed") == qualified,
          "a split Rectangle (uneven parameters): the same target")
finally:
    native_nearest._polyline_samples = real

real_platform, real_machine = sys.platform, platform.machine
off = False
try:
    verdicts = {}
    for plat, machine in (("linux", "x86_64"), ("linux", "aarch64"), ("darwin", "arm64"),
                          ("darwin", "x86_64"), ("win32", "AMD64")):
        sys.platform, platform.machine = plat, (lambda m=machine: m)
        native_nearest._polyline_sample_state = None
        verdicts[(plat, machine)] = native_nearest.polyline_sample_capability() == "qualified"
        if plat == "linux" and machine == "aarch64":
            off = (native_nearest.sample(rect, 128) is None
                   and fields(bridge.curve_snap_target(rect, name="p")) == fields(point_at_target(rect)))
finally:
    sys.platform, platform.machine = real_platform, real_machine
    native_nearest._polyline_sample_state = None
check(off, "on Linux aarch64 samples answers None and the target is unchanged")
check(verdicts == {("linux", "x86_64"): True, ("linux", "aarch64"): False,
                   ("darwin", "arm64"): False, ("darwin", "x86_64"): False,
                   ("win32", "AMD64"): False},
      f"the gate qualifies only Linux x86-64: {verdicts}")

print("\n-- the runtime SDK witness parity is retired --")
check(not any(hasattr(native_nearest, name) for name in
              ("_point_at_samples", "_polyline_sample_witnesses", "_polyline_sample_parity",
               "_polyline_witness_curves")),
      "witness polylines and their SDK PointAt bits are frozen in sample_witnesses.rs")

for t0, t1 in ((-1e308, 1e308), (0.0, 1e308)):
    wide = r3.PolylineCurve([P(0, 0, 0), P(2, 4, 8), P(3, 1, 0)])
    wide.Domain = r3.Interval(t0, t1)
    check(wide.Domain.T0 == t0 and wide.Domain.T1 == t1
          and native_nearest.sample(wide, 4) is None
          and packed(bridge.sample_curve_xyz(wide, 4)) == packed(point_at_samples(wide, 4)),
          f"finite domain {t0}, {t1} refuses native arithmetic and preserves SDK bits")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
