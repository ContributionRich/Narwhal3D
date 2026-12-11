#!/usr/bin/env python3
"""Required native PolyCurve display samples (narwhal_pure_core_polycurve_samples).

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_polycurve_samples.py

`native_nearest.sample` hands a PolyCurve's `Encode()` record, which holds every segment's
own record, to Rust (native/pure_core/src/line_samples.rs). Rust evaluates LineCurve,
ArcCurve, PolylineCurve, NurbsCurve, and nested PolyCurve segments at `T0 + span * i / n`.
These samples are display-only (never document geometry). The witness polycurves' SDK bits
are frozen in native/pure_core/tests/sample_witnesses.rs. There is no platform gate, no
span cap fallback, and no Python PointAt fallback: a missing library raises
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


def joined_sample():
    """A line, a polyline and a cubic, end to end: what Join makes of three curves."""
    pc = r3.PolyCurve()
    pc.Append(r3.LineCurve(P(0, 0, 0), P(10, 0, 0)))
    pc.Append(r3.PolylineCurve([P(10, 0, 0), P(15, 3, 0), P(20, 0, 0), P(25, 4, 0)]))
    pc.Append(r3.NurbsCurve.CreateControlPointCurve(
        [P(25, 4, 0), P(30, 8, 0), P(35, 0, 0), P(40, 5, 0)], 3))
    return pc


joined = joined_sample()
here = (sys.platform, platform.machine())
print(f"platform {here}: required native polycurve samples")


def random_segment(rng, start, scale):
    kind = rng.randrange(5)
    if kind == 0:
        curve = r3.LineCurve(start, rand_point(rng, scale))
    elif kind == 1:
        curve = r3.PolylineCurve([start] + [rand_point(rng, scale)
                                            for _ in range(rng.randrange(1, 6))])
    elif kind in (2, 3):
        degree = rng.choice((2, 3, 5))
        curve = r3.NurbsCurve.CreateControlPointCurve(
            [start] + [rand_point(rng, scale) for _ in range(degree + rng.randrange(0, 4))], degree)
    else:
        curve = r3.NurbsCurve(3, True, 3, 3)       # a rational quadratic, as a conic
        for i, a in enumerate((start, rand_point(rng, scale), rand_point(rng, scale))):
            w = rng.uniform(0.3, 2.0) if i == 1 else 1.0
            curve.Points[i] = r3.Point4d(a.X * w, a.Y * w, a.Z * w, w)
        for i, k in enumerate((0.0, 0.0, 1.0, 1.0)):
            curve.Knots[i] = k
    if rng.random() < 0.5:
        t0 = rng.uniform(-50.0, 50.0)
        curve.Domain = r3.Interval(t0, t0 + rng.uniform(1e-3, 30.0))
    return curve


def rand_point(rng, scale):
    return P(*(rng.choice((rng.uniform(-1, 1) * scale, 0.0, -0.0)) if rng.random() < 0.05
               else rng.uniform(-1, 1) * scale for _ in range(3)))


def random_polycurve(rng, kinds, depth=0):
    scale = rng.choice((1.0, 1e-9, 1e-3, 1e3, 1e9, 1e15))
    pc = r3.PolyCurve()
    end = rand_point(rng, scale)
    for _ in range(rng.randrange(1, 7)):
        if depth < 2 and rng.random() < 0.1:
            inner = random_polycurve(rng, kinds, depth + 1)
            if pc.SegmentCount and not inner.SetStartPoint(pc.PointAtEnd):
                continue
            appended = pc.Append(inner)
        else:
            appended = pc.Append(random_segment(rng, end, scale))
        if appended:
            end = pc.PointAtEnd
    if pc.IsNested:
        kinds.add("nested")
    if rng.random() < 0.3:
        pc.Reverse()
        kinds.add("reversed")
    if rng.random() < 0.3:
        t0 = rng.choice((0.0, -0.0, rng.uniform(-1e4, 1e4)))
        pc.Domain = r3.Interval(t0, t0 + rng.choice((1.0, rng.uniform(1e-3, 1e4))))
        kinds.add("shifted domain")
    return pc


print("\n-- the Rust evaluation gives PointAt's bits --")
rng = random.Random(20261123)
curves = total = differ = refused = refused_valid = 0
kinds = set()
while total < 400_000:
    curve = random_polycurve(rng, kinds)
    if curve.SegmentCount == 0:
        continue
    if rng.random() < 0.15:                   # uneven parameters, as Split leaves them
        d = curve.Domain
        try:
            pieces = curve.Split(d.T0 + (d.T1 - d.T0) * rng.uniform(0.2, 0.8))
        except TypeError:                     # rhino3dm's Split when it refuses
            pieces = None
        if pieces and type(pieces[0]) is r3.PolyCurve:
            curve = pieces[rng.randrange(len(pieces))]
            kinds.add("split")
    if type(curve) is not r3.PolyCurve:
        continue
    n = rng.choice((1, 3, 7, 64, 128, 255))
    want = point_at_samples(curve, n)
    curves += 1
    total += len(want)
    try:
        got = native_nearest.sample(curve, n)
    except native_nearest.NearestInputError:
        # A SetDomain far from the segments' lengths can round m_t intervals to zero;
        # IsValid rejects that and Rust refuses it with NearestInputError.
        refused += 1
        refused_valid += curve.IsValid
    else:
        differ += packed(got) != packed(want)
check(differ == 0 and refused_valid == 0 and refused < curves // 50,
      f"{total} points on {curves} polycurves of lines, polylines, NURBS and rational "
      f"conics (scales 1e-9..1e15, -0.0, {', '.join(sorted(kinds))}): "
      f"{differ} polycurves differ; the {refused} refused are all invalid")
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
arc_pc = r3.PolyCurve()
arc_pc.Append(r3.ArcCurve.CreateFromArc(r3.Arc(P(0, 0, 0), P(1, 1, 0), P(2, 0, 0))))
arc_pc.Append(r3.LineCurve(P(2, 0, 0), P(5, 0, 0)))
arc_got, arc_want = native_nearest.sample(arc_pc, 32), point_at_samples(arc_pc, 32)
arc_err = max(math.dist(a, b) for a, b in zip(arc_got, arc_want))
check(len(arc_got) == 33 and arc_err < 1e-12,
      f"a PolyCurve with an ArcCurve segment is sampled natively (max diff {arc_err:.2e})")

print("\n-- only PolyCurve takes the route; many-span polycurves also route to Rust --")
others = {
    "LineCurve": r3.LineCurve(P(0, 0, 0), P(1, 1, 0)),
    "PolylineCurve": r3.PolylineCurve([P(0, 0, 0), P(1, 1, 0), P(2, 0, 0)]),
    "circle": r3.Circle(P(0, 0, 0), 2.0).ToNurbsCurve(),
}
before = native_nearest._native_polycurve_sample_calls
for c in others.values():
    native_nearest.sample(c, 16)
check(native_nearest._native_polycurve_sample_calls == before,
      f"{', '.join(others)}: never the polycurve route (their own evaluation)")


def raises(exc_type, fn):
    try:
        fn()
    except exc_type:
        return True
    return False


check(raises(native_nearest.NearestInputError, lambda: native_nearest.sample(joined, 0))
      and raises(native_nearest.NearestInputError, lambda: native_nearest.sample(joined, -3)),
      "a sample count below 1 raises NearestInputError (no Python fallback)")


def chain(spans):
    """A polycurve of `spans` cubic Beziers (one span each)."""
    pc = r3.PolyCurve()
    for i in range(spans):
        pc.Append(r3.NurbsCurve.CreateControlPointCurve(
            [P(3 * i, 0, 0), P(3 * i + 1, 1, 0), P(3 * i + 2, -1, 0), P(3 * i + 3, 0, 0)], 3))
    return pc


many_spans = chain(12)
before = native_nearest._native_polycurve_sample_calls
routed = native_nearest.sample(many_spans, 8)
check(many_spans.SpanCount == 12
      and native_nearest._native_polycurve_sample_calls == before + 1
      and packed(routed) == packed(point_at_samples(many_spans, 8)),
      "a 12-span polycurve with 8 intervals routes to Rust (no span-cap Python fallback)")

print("\n-- curve_snap_target samples a polycurve with Rust --")
before = native_nearest._native_polycurve_sample_calls
target = bridge.curve_snap_target(joined, name="p")
check(native_nearest._native_polycurve_sample_calls == before + 1
      and packed(target.points) == packed(point_at_samples(joined, 128)),
      "a joined curve's target routes through required native polycurve samples")
split = joined.Split(13.7)[1]
before = native_nearest._native_polycurve_sample_calls
split_target = bridge.curve_snap_target(split, name="p")
check(type(split) is r3.PolyCurve
      and native_nearest._native_polycurve_sample_calls == before + 1
      and packed(split_target.points) == packed(point_at_samples(split, 128)),
      "a split joined curve (trimmed first segment): required native polycurve samples")

print("\n-- missing library raises NativeNearestError (no PointAt fallback) --")
saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-pure-core.lib")
    check(raises(native_nearest.NativeNearestError, lambda: native_nearest.sample(joined, 6))
          and raises(native_nearest.NativeNearestError, lambda: bridge.sample_curve_xyz(joined, 6)),
          "missing library raises NativeNearestError instead of falling back to PointAt")
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env

print("\n-- platform gate, span cap, and runtime SDK witness parity are retired --")
check(not any(hasattr(native_nearest, name) for name in
              ("_point_at_samples", "_polycurve_sample_witnesses", "_polycurve_sample_parity",
               "POLYCURVE_SAMPLES_QUALIFIED_PLATFORMS", "POLYCURVE_SAMPLES_PER_SPAN",
               "polycurve_sample_capability", "_polycurve_sample_state")),
      "platform gate, span cap, capability, and witness parity symbols are retired")

print("\n-- finite overflow raises NearestInputError (no Python fallback) --")
for t0, t1 in ((-1e308, 1e308), (0.0, 1e308)):
    wide = joined_sample()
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
fn = c.CDLL(sys.argv[1]).narwhal_pure_core_polycurve_samples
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
                        record(joined).hex()], capture_output=True, text=True, timeout=60)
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


slow = best(lambda: point_at_samples(joined, 128), 50)
fast = best(lambda: native_nearest.sample(joined, 128), 200)
print(f"  samples: PointAt {slow * 1e6:7.1f} us, Rust {fast * 1e6:6.1f} us ({slow / fast:.1f}x)")
for spans in (16, 64):
    pc = chain(spans)
    slow = best(lambda: point_at_samples(pc, 128), 20)
    fast = best(lambda: native_nearest.sample(pc, 128), 50)
    print(f"  {spans} cubic segments, 129 samples: PointAt {slow * 1e6:7.1f} us, "
          f"Rust {fast * 1e6:6.1f} us ({slow / fast:.1f}x)")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
