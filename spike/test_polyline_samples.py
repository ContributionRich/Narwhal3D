#!/usr/bin/env python3
"""Required native PolylineCurve display samples (narwhal_pure_core_polyline_samples).

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_polyline_samples.py

`native_nearest.sample` hands a PolylineCurve's `Encode()` record to Rust
(native/pure_core/src/line_samples.rs), which evaluates it with openNURBS's
`ON_PolylineCurve::Evaluate` (eb92af3, ported in curvex.rs) at `T0 + span * i / n`.
These samples are display-only (never document geometry). The witness polylines' SDK bits
are frozen in native/pure_core/tests/sample_witnesses.rs. There is no platform gate, no
length cap fallback, and no Python PointAt fallback: a missing library raises
NativeNearestError and invalid input raises NearestInputError.
"""
import base64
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


def record(curve):
    return base64.b64decode(curve.Encode()["data"])


P = r3.Point3d
rect = r3.PolylineCurve([P(0, 0, 0), P(3.1, 0, 0), P(3.1, 2.2, 0), P(0, 2.2, 0), P(0, 0, 0)])
here = (sys.platform, platform.machine())
print(f"platform {here}: required native polyline samples")

print("\n-- the Rust evaluation gives PointAt's bits --")
rng = random.Random(20261121)
curves = total = differ = 0
kinds = set()
while total < 400_000:
    scale = rng.choice((1.0, 1e-9, 1e-3, 1e3, 1e9, 1e15))
    count = rng.choice((2, 3, 4, 5, 8, 17, 40))
    points = [[rng.uniform(-1, 1) * scale for _ in range(3)] for _ in range(count)]
    for p in points:                          # signed zeros, flat and repeated points
        for k in range(3):
            if rng.random() < 0.1:
                p[k] = rng.choice((0.0, -0.0))
    if rng.random() < 0.2:
        for p in points:
            p[2] = -0.0
        kinds.add("planar -0.0")
    if rng.random() < 0.1 and count > 2:
        i = rng.randrange(count - 1)
        points[i + 1] = list(points[i])
        kinds.add("repeated point")
    if rng.random() < 0.2:
        points[-1] = list(points[0])
        kinds.add("closed")
    curve = r3.PolylineCurve([P(*p) for p in points])
    if rng.random() < 0.6:
        t0 = rng.choice((0.0, -0.0, rng.uniform(-1e4, 1e4)))
        curve.Domain = r3.Interval(t0, t0 + rng.choice((1.0, 3.0, rng.uniform(1e-6, 1e6))))
        kinds.add("shifted domain")
    if rng.random() < 0.25:                   # uneven parameters, as Split leaves them
        d = curve.Domain
        pieces = curve.Split(d.T0 + (d.T1 - d.T0) * rng.uniform(0.2, 0.8))
        if pieces:
            curve = pieces[rng.randrange(len(pieces))]
            kinds.add("split")
    n = rng.choice((1, 2, 3, 7, 64, 128, 255))
    got, want = native_nearest.sample(curve, n), point_at_samples(curve, n)
    curves += 1
    total += len(want)
    differ += got is None or packed(got) != packed(want)
check(differ == 0,
      f"{total} points on {curves} polylines (scales 1e-9..1e15, {', '.join(sorted(kinds))}): "
      f"{differ} polylines differ")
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

print("\n-- only PolylineCurve takes the route; long polylines also route to Rust --")
others = {
    "LineCurve": r3.LineCurve(P(0, 0, 0), P(1, 1, 0)),
    "degree-1 NurbsCurve": r3.NurbsCurve.Create(False, 1, [P(0, 0, 0), P(1, 1, 0)]),
    "circle": r3.Circle(P(0, 0, 0), 2.0).ToNurbsCurve(),
}
before = native_nearest._native_polyline_sample_calls
for c in others.values():
    native_nearest.sample(c, 16)
check(native_nearest._native_polyline_sample_calls == before,
      f"{', '.join(others)}: never the polyline route (their own evaluation)")


def raises(exc_type, fn):
    try:
        fn()
    except exc_type:
        return True
    return False


check(raises(native_nearest.NearestInputError, lambda: native_nearest.sample(rect, 0))
      and raises(native_nearest.NearestInputError, lambda: native_nearest.sample(rect, -3)),
      "a sample count below 1 raises NearestInputError (no Python fallback)")
long_poly = r3.PolylineCurve([P(i * 0.25, (i % 5) * 0.1, 0.0) for i in range(200)])
before = native_nearest._native_polyline_sample_calls
routed = native_nearest.sample(long_poly, 8)
check(native_nearest._native_polyline_sample_calls == before + 1
      and packed(routed) == packed(point_at_samples(long_poly, 8)),
      "a 200-point polyline with 8 intervals routes to Rust (no length-cap Python fallback)")

print("\n-- curve_snap_target samples a polyline with Rust --")
before = native_nearest._native_polyline_sample_calls
target = bridge.curve_snap_target(rect, name="p")
check(native_nearest._native_polyline_sample_calls == before + 1
      and packed(target.points) == packed(point_at_samples(rect, 128)),
      "a Rectangle's target routes through required native polyline samples")
split = rect.Split(1.37)[1]
before = native_nearest._native_polyline_sample_calls
split_target = bridge.curve_snap_target(split, name="p")
check(native_nearest._native_polyline_sample_calls == before + 1
      and packed(split_target.points) == packed(point_at_samples(split, 128)),
      "a split Rectangle (uneven parameters): required native polyline samples")

print("\n-- missing library raises NativeNearestError (no PointAt fallback) --")
saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-pure-core.lib")
    check(raises(native_nearest.NativeNearestError, lambda: native_nearest.sample(rect, 8))
          and raises(native_nearest.NativeNearestError, lambda: bridge.sample_curve_xyz(rect, 8)),
          "missing library raises NativeNearestError instead of falling back to PointAt")
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env

print("\n-- platform gate, length cap, and runtime SDK witness parity are retired --")
check(not any(hasattr(native_nearest, name) for name in
              ("_point_at_samples", "_polyline_sample_witnesses", "_polyline_sample_parity",
               "_polyline_witness_curves", "POLYLINE_SAMPLES_QUALIFIED_PLATFORMS",
               "POLYLINE_SAMPLES_POINTS_PER_SAMPLE", "polyline_sample_capability",
               "_polyline_sample_state")),
      "platform gate, length cap, capability, and witness parity symbols are retired")

print("\n-- finite overflow raises NearestInputError (no Python fallback) --")
for t0, t1 in ((-1e308, 1e308), (0.0, 1e308)):
    wide = r3.PolylineCurve([P(0, 0, 0), P(2, 4, 8), P(3, 1, 0)])
    wide.Domain = r3.Interval(t0, t1)
    check(wide.Domain.T0 == t0 and wide.Domain.T1 == t1
          and raises(native_nearest.NearestInputError,
                     lambda c=wide: native_nearest.sample(c, 4))
          and raises(native_nearest.NearestInputError,
                     lambda c=wide: bridge.sample_curve_xyz(c, 4)),
          f"finite domain {t0}, {t1} raises NearestInputError instead of falling back")

print("\n-- malformed calls to the export are refused, writing nothing (child process) --")
PROBE = r"""
import ctypes as c, json, sys
fn = c.CDLL(sys.argv[1]).narwhal_pure_core_polyline_samples
D, Z = c.POINTER(c.c_double), c.c_size_t
fn.argtypes = [c.c_void_p, Z, Z, D, Z]
fn.restype = c.c_int32
rec = bytes.fromhex(sys.argv[2])
buf = c.create_string_buffer(rec, len(rec))
out = (c.c_double * 30)(*[-9.0] * 30)
shared = (c.c_double * (len(rec) // 8 + 31))()
c.memmove(shared, rec, len(rec))
got = {
    "n = 0": fn(buf, len(rec), 0, out, 30),
    "n = 2**20 + 1": fn(buf, len(rec), 2**20 + 1, out, 30),
    "n = SIZE_MAX": fn(buf, len(rec), 2**64 - 1, out, 30),
    "small buffer": fn(buf, len(rec), 9, out, 29),
    "not a record": fn(b"not a record", 12, 4, out, 30),
    "truncated record": fn(buf, len(rec) - 1, 4, out, 30),
    "empty record": fn(None, 0, 4, out, 30),
    "null record": fn(None, len(rec), 4, out, 30),
    "null out": fn(buf, len(rec), 4, None, 30),
    "out overlapping the record": fn(shared, len(rec), 4, shared, 30),
}
print(json.dumps({"statuses": got, "untouched": list(out) == [-9.0] * 30}))
"""
child = subprocess.run([sys.executable, "-I", "-c", PROBE, os.environ["NARWHAL_PURE_CORE"],
                        record(rect).hex()], capture_output=True, text=True, timeout=60)
result = json.loads(child.stdout or "{}")
want = {"n = 0": -2, "n = 2**20 + 1": -2, "n = SIZE_MAX": -2, "small buffer": -3,
        "not a record": 1, "truncated record": 1, "empty record": 1, "null record": -1,
        "null out": -1, "out overlapping the record": -1}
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


slow = best(lambda: point_at_samples(rect, 128), 50)
fast = best(lambda: native_nearest.sample(rect, 128), 200)
print(f"  samples: PointAt {slow * 1e6:7.1f} us, Rust {fast * 1e6:6.1f} us ({slow / fast:.1f}x)")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
