#!/usr/bin/env python3
"""Required native LineCurve display samples (narwhal_pure_core_line_samples).

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_line_samples.py

`native_nearest.sample` hands a LineCurve's ends and domain to Rust
(native/pure_core/src/line_samples.rs), which repeats openNURBS's `ON_LineCurve::Evaluate`
and `ON_Line::PointAt` (eb92af3) at `T0 + span * i / n`. These samples are display-only
(never document geometry). The witness lines' SDK bits are frozen in
native/pure_core/tests/sample_witnesses.rs. There is no platform gate and no Python
PointAt fallback: a missing library raises NativeNearestError and invalid input raises
NearestInputError. Malformed calls go to the export in a child process.
"""
import importlib.util
import json
import math
import os
import platform
import random
import struct
import subprocess
import sys
import time
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.environ.setdefault("NARWHAL_PURE_CORE", os.path.join(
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
print(f"platform {here}: required native line samples")

print("\n-- the Rust evaluation gives PointAt's bits --")
rng = random.Random(20261114)
lines = total = differ = 0
for _ in range(4000):
    scale = rng.choice((1.0, 1e-9, 1e-3, 1e3, 1e9, 1e15))
    ends = [[rng.uniform(-1, 1) * scale for _ in range(3)] for _ in range(2)]
    for end in ends:                          # shared and signed-zero coordinates
        for k in range(3):
            if rng.random() < 0.1:
                end[k] = rng.choice((0.0, -0.0))
    if rng.random() < 0.15:
        k = rng.randrange(3)
        ends[1][k] = ends[0][k]
    curve = r3.LineCurve(r3.Point3d(*ends[0]), r3.Point3d(*ends[1]))
    if rng.random() < 0.6:
        t0 = rng.choice((0.0, -0.0, rng.uniform(-1e4, 1e4)))
        curve.Domain = r3.Interval(t0, t0 + rng.choice((1.0, 3.0, rng.uniform(1e-6, 1e6))))
    n = rng.choice((1, 2, 3, 7, 64, 128, 255, 1000))
    got, want = native_nearest.sample(curve, n), point_at_samples(curve, n)
    lines += 1
    total += len(want)
    differ += got is None or packed(got) != packed(want)
check(differ == 0 and total > 400_000,
      f"{total} points on {lines} lines (scales 1e-9..1e15, -0.0, shared coordinates, "
      f"shifted domains): {differ} lines differ")
# T0 + span * 3 / 3 rounds one ulp past T1, so s > 1 and (1 - s) * 0.0 is -0.0: the
# last point keeps the end's -0.0, which `PointAtEnd` (+0.0) would have lost
neg = r3.LineCurve(r3.Point3d(21746754.257355727, 0.0, 568173071.4154744),
                   r3.Point3d(953038915.070224, -0.0, 468194674.0347103))
neg.Domain = r3.Interval(0.0, 936643351.9404957)
check(packed(native_nearest.sample(neg, 3)) == packed(point_at_samples(neg, 3))
      and math.copysign(1.0, native_nearest.sample(neg, 3)[3][1]) == -1.0,
      "a -0.0 end coordinate past T1 by one ulp: PointAt's -0.0, read from curve.Line")

print("\n-- only LineCurve takes the route; invalid counts raise NearestInputError --")
others = {
    "degree-1 NurbsCurve": r3.NurbsCurve.Create(False, 1, [r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 0)]),
    "PolylineCurve": r3.PolylineCurve([r3.Point3d(0, 0, 0), r3.Point3d(1, 0, 0), r3.Point3d(1, 1, 0)]),
    "circle": r3.Circle(r3.Point3d(0, 0, 0), 2.0).ToNurbsCurve(),
}
before = native_nearest._native_line_calls
for c in others.values():
    native_nearest.sample(c, 16)
check(native_nearest._native_line_calls == before,
      f"{', '.join(others)}: never the line route (their own evaluation)")
line = r3.LineCurve(r3.Point3d(1, 2, 3), r3.Point3d(-4, 5, 0.5))


def raises(exc_type, fn):
    try:
        fn()
    except exc_type:
        return True
    return False


check(raises(native_nearest.NearestInputError, lambda: native_nearest.sample(line, 0))
      and raises(native_nearest.NearestInputError, lambda: native_nearest.sample(line, -3)),
      "a sample count below 1 raises NearestInputError (no Python fallback)")

print("\n-- curve_snap_target samples a line with Rust --")
before = native_nearest._native_line_calls
target = bridge.curve_snap_target(line, name="l")
check(native_nearest._native_line_calls == before + 1
      and packed(target.points) == packed(point_at_samples(line, 128)),
      "curve_snap_target routes through required native line samples")

print("\n-- missing library raises NativeNearestError (no PointAt fallback) --")
saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-pure-core.lib")
    check(raises(native_nearest.NativeNearestError, lambda: native_nearest.sample(line, 4))
          and raises(native_nearest.NativeNearestError, lambda: bridge.sample_curve_xyz(line, 4)),
          "missing library raises NativeNearestError instead of falling back to PointAt")
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env

print("\n-- platform gate and runtime SDK witness parity are retired --")
check(not any(hasattr(native_nearest, name) for name in
              ("_point_at_samples", "_line_witness_curves", "_line_parity", "_LINE_WITNESSES",
               "LINE_QUALIFIED_PLATFORMS", "line_capability", "_line_state")),
      "platform gate, capability, and witness parity symbols are retired")

print("\n-- finite overflow raises NearestInputError (no Python fallback) --")
for t0, t1 in ((-1e308, 1e308), (0.0, 1e308)):
    overflow_line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(2, 4, 8))
    overflow_line.Domain = r3.Interval(t0, t1)
    check(overflow_line.Domain.T0 == t0 and overflow_line.Domain.T1 == t1
          and raises(native_nearest.NearestInputError,
                     lambda c=overflow_line: native_nearest.sample(c, 4))
          and raises(native_nearest.NearestInputError,
                     lambda c=overflow_line: bridge.sample_curve_xyz(c, 4)),
          f"finite domain {t0}, {t1} raises NearestInputError instead of falling back")

print("\n-- malformed calls to the export are refused, writing nothing (child process) --")
PROBE = r"""
import ctypes as c, json, sys
fn = c.CDLL(sys.argv[1]).narwhal_pure_core_line_samples
D, Z = c.POINTER(c.c_double), c.c_size_t
fn.argtypes = [D, c.c_double, c.c_double, Z, D, Z]
fn.restype = c.c_int32
line = (c.c_double * 6)(0, 0, 0, 1, 2, 3)
nan = (c.c_double * 6)(0, 0, 0, float("nan"), 2, 3)
out = (c.c_double * 30)(*[-9.0] * 30)
got = {
    "reversed domain": fn(line, 1.0, 0.0, 4, out, 30),
    "empty domain": fn(line, 1.0, 1.0, 4, out, 30),
    "nan domain": fn(line, float("nan"), 1.0, 4, out, 30),
    "nan end": fn(nan, 0.0, 1.0, 4, out, 30),
    "n = 0": fn(line, 0.0, 1.0, 0, out, 30),
    "n = 2**20 + 1": fn(line, 0.0, 1.0, 2**20 + 1, out, 30),
    "n = SIZE_MAX": fn(line, 0.0, 1.0, 2**64 - 1, out, 30),
    "small buffer": fn(line, 0.0, 1.0, 9, out, 29),
    "null line": fn(None, 0.0, 1.0, 4, out, 30),
    "null out": fn(line, 0.0, 1.0, 4, None, 30),
}
print(json.dumps({"statuses": got, "untouched": list(out) == [-9.0] * 30}))
"""
child = subprocess.run([sys.executable, "-I", "-c", PROBE, os.environ["NARWHAL_PURE_CORE"]],
                       capture_output=True, text=True, timeout=60)
result = json.loads(child.stdout or "{}")
want = {"reversed domain": -2, "empty domain": -2, "nan domain": -2, "nan end": -2,
        "n = 0": -2, "n = 2**20 + 1": -2, "n = SIZE_MAX": -2, "small buffer": -3,
        "null line": -1, "null out": -1}
check(child.returncode == 0 and result.get("statuses") == want and result.get("untouched"),
      f"{len(want)} malformed calls refused with their statuses, nothing written "
      f"(exit {child.returncode}: {result.get('statuses')})")

print("\n-- cost of 129 samples (best of 5) --")


def best(fn, reps):
    out = math.inf
    for _ in range(5):
        start = time.perf_counter()
        for _ in range(reps):
            fn()
        out = min(out, (time.perf_counter() - start) / reps)
    return out


slow = best(lambda: point_at_samples(line, 128), 50)
fast = best(lambda: native_nearest.sample(line, 128), 200)
print(f"  PointAt {slow * 1e6:7.1f} us, Rust {fast * 1e6:6.1f} us ({slow / fast:.1f}x)")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
