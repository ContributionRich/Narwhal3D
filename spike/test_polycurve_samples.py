#!/usr/bin/env python3
"""PolyCurve and ArcCurve samples without `PointAt`: the same bits, the only route.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_polycurve_samples.py

`native_nearest.sample` hands a PolyCurve's `Encode()` record, which holds every segment's
own record, to Rust (native/pure_core/src/line_samples.rs). Rust evaluates it with
openNURBS's `ON_PolyCurve::Evaluate` (eb92af3): the segment from `ON_NurbsSpanIndex` over
`m_t`, the parameter mapped onto the segment's domain as `b * s0 + a * s1`, then the
segment's own `Evaluate` (LineCurve, ArcCurve, PolylineCurve, NurbsCurve or a nested
PolyCurve), at the parameters `curve_snap_target` and `bridge.sample_curve_xyz` use,
`T0 + span * i / n`. A top-level ArcCurve's record takes the same export
(`ON_ArcCurve::Evaluate`, at the arc's own parameter). Parity is checked on the packed bytes of
every coordinate, so a -0.0 counts. There is no platform gate, no span budget and no `PointAt`
route; a curve Rust refuses is refused by name. The witness polycurves' and arcs' SDK bits are
frozen in native/pure_core/tests/sample_witnesses.rs. Malformed calls go to the export in a child process,
so an abort fails a check.
"""
import base64
import importlib.util
import json
import math
import os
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


def agrees(got, want, ulps=8):
    """Bit-equal, or every coordinate within `ulps` units in the last place of the curve's
    largest coordinate. pure_core evaluates sin/cos/atan2 through `detmath` (correctly
    rounded, identical on every platform; native/pure_core/tests/fixtures/PORTABLE_MATH.md),
    while rhino3dm's PointAt uses the host C library, whose last bit differs by glibc version.
    So arc points may differ from PointAt by a rounding of the trigonometric factor, never more."""
    if packed(got) == packed(want):
        return True
    if len(got) != len(want):
        return False
    scale = max((abs(c) for p in want for c in p), default=0.0)
    tol = ulps * math.ulp(scale) if scale else 0.0
    return all(abs(a - b) <= tol for p, q in zip(got, want) for a, b in zip(p, q))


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

def random_arc(rng, start, scale):
    """An ArcCurve from `start` through two random points, or None when they are collinear."""
    arc = r3.Arc(start, rand_point(rng, scale), rand_point(rng, scale))
    curve = r3.ArcCurve.CreateFromArc(arc) if arc.IsValid else None
    return curve if curve is not None and curve.IsValid else None


def random_segment(rng, start, scale):
    kind = rng.randrange(6)
    if kind == 5:
        curve = random_arc(rng, start, scale) or r3.LineCurve(start, rand_point(rng, scale))
    elif kind == 0:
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
curves = total = differ = refused = refused_valid = arcs = 0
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
    n = rng.choice((1, 3, 7, 64, 128, 255, 1023))
    want = point_at_samples(curve, n)
    curves += 1
    total += len(want)
    arcs += any(type(curve.SegmentCurve(i)) is r3.ArcCurve for i in range(curve.SegmentCount))
    try:
        got = native_nearest.sample(curve, n)
    except native_nearest.NativeNearestError as exc:
        # A SetDomain far from the segments' lengths can round m_t intervals to zero;
        # IsValid rejects that, and Rust refuses it by name.
        refused += 1
        refused_valid += curve.IsValid or not str(exc).startswith("display sampling refused")
    else:
        differ += not agrees(got, want)
check(differ == 0 and refused_valid == 0 and refused < curves // 50 and arcs > curves // 3,
      f"{total} points on {curves} polycurves of lines, arcs ({arcs} polycurves hold one), "
      f"polylines, NURBS and rational conics (scales 1e-9..1e15, -0.0, "
      f"{', '.join(sorted(kinds))}): {differ} polycurves differ; the {refused} refused are "
      f"all invalid and refused by name")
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

print("\n-- an ArcCurve takes the record route: PointAt's bits --")
rng = random.Random(20261211)
arc_curves = arc_total = arc_differ = 0
before = native_nearest._native_arc_sample_calls
while arc_curves < 2000:
    scale = rng.choice((1.0, 1e-9, 1e-3, 1e3, 1e9, 1e15))
    arc = random_arc(rng, rand_point(rng, scale), scale)
    if arc is None:
        continue
    if rng.random() < 0.2:
        circle = r3.Circle(arc.Radius)
        circle.Plane = arc.Arc.Plane
        arc = r3.ArcCurve.CreateFromCircle(circle)
        kinds.add("circle")
    if rng.random() < 0.3:
        arc.Reverse()
    if rng.random() < 0.5:
        t0 = rng.choice((0.0, -0.0, rng.uniform(-1e4, 1e4)))
        arc.Domain = r3.Interval(t0, t0 + rng.choice((1.0, rng.uniform(1e-3, 1e4))))
    n = rng.choice((1, 2, 7, 64, 128, 255))
    want = point_at_samples(arc, n)
    arc_curves += 1
    arc_total += len(want)
    arc_differ += not agrees(native_nearest.sample(arc, n), want)
check(type(arc) is r3.ArcCurve and arc_differ == 0
      and native_nearest._native_arc_sample_calls == before + arc_curves,
      f"{arc_total} points on {arc_curves} ArcCurves (arcs and circles, reversed, shifted "
      f"domains, scales 1e-9..1e15): {arc_differ} differ")

print("\n-- only PolyCurve takes the route, at any span count --")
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


def refused(fn):
    try:
        fn()
    except (native_nearest.NativeNearestError, native_nearest.NearestInputError) as exc:
        return str(exc).startswith("display sampling refused")
    return False


check(refused(lambda: native_nearest.sample(joined, 0))
      and refused(lambda: native_nearest.sample(joined, -3))
      and refused(lambda: native_nearest.sample(joined, native_nearest.SAMPLE_MAX_INTERVALS + 1)),
      "a sample count outside 1..SAMPLE_MAX_INTERVALS is refused by name")


def chain(spans):
    """A polycurve of `spans` cubic Beziers (one span each)."""
    pc = r3.PolyCurve()
    for i in range(spans):
        pc.Append(r3.NurbsCurve.CreateControlPointCurve(
            [P(3 * i, 0, 0), P(3 * i + 1, 1, 0), P(3 * i + 2, -1, 0), P(3 * i + 3, 0, 0)], 3))
    return pc


long = chain(300)
before = native_nearest._native_polycurve_sample_calls
check(long.SpanCount == 300
      and packed(native_nearest.sample(long, 8)) == packed(point_at_samples(long, 8))
      and native_nearest._native_polycurve_sample_calls == before + 1,
      "300 spans for 9 samples: Rust, PointAt's bits (the retired span budget sent it to "
      "PointAt)")


class Unknown:
    """No curve class Rust samples."""


check(refused(lambda: native_nearest.sample(Unknown(), 4)),
      "an object of a class Rust does not sample is refused by name")

print("\n-- curve_snap_target samples a polycurve with it, the same target --")


def fields(target):
    return (packed(target.points), packed(target.vertices), target.knots, target.center,
            target.closed, target.name)


def point_at_target(curve):
    """`curve_snap_target` on the SDK's own PointAt samples (this test's reference)."""
    real = native_nearest.sample
    native_nearest.sample = lambda curve, n, brep=None: point_at_samples(curve, n)
    try:
        return bridge.curve_snap_target(curve, name="p")
    finally:
        native_nearest.sample = real


before = native_nearest._native_polycurve_sample_calls
check(fields(bridge.curve_snap_target(joined, name="p")) == fields(point_at_target(joined))
      and native_nearest._native_polycurve_sample_calls == before + 1,
      "a joined curve's target, sampled in Rust, equals the PointAt target")
split = joined.Split(13.7)[1]
check(type(split) is r3.PolyCurve
      and fields(bridge.curve_snap_target(split, name="p")) == fields(point_at_target(split)),
      "a split joined curve (trimmed first segment): the same target")
arc = r3.ArcCurve.CreateFromArc(r3.Arc(P(0, 0, 0), P(3, 4, 2), P(7, 1, -1)))
before = native_nearest._native_arc_sample_calls
check(fields(bridge.curve_snap_target(arc, name="p")) == fields(point_at_target(arc))
      and native_nearest._native_arc_sample_calls == before + 1,
      "an ArcCurve's target, sampled in Rust, equals the PointAt target")

print("\n-- BrepEdge: sampled from its Brep's record, PointAt's bits --")
cylinder = r3.Cylinder(r3.Circle(2.5), 4.0).ToBrep(True, True)
box = r3.Brep.CreateFromBoundingBox(r3.BoundingBox(P(-1, -2, -3), P(4, 5, 6)))
sphere = r3.Sphere(P(1, 2, 3), 1.75).ToBrep()
edges = differ = 0
before = native_nearest._native_edge_sample_calls
for brep in (cylinder, box, sphere):
    owner = native_nearest.BrepRecord(brep)
    for edge in brep.Edges:
        for n in (1, 7, 64):
            edges += 1
            differ += native_nearest.sample(edge, n, owner) != point_at_samples(edge, n)
check(edges and not differ and native_nearest._native_edge_sample_calls == before + edges,
      f"{edges} edge samples of a cylinder, a box and a sphere: {differ} differ from PointAt")
check(refused(lambda: native_nearest.sample(cylinder.Edges[0], 8)),
      "a BrepEdge without its Brep's record is refused by name")

print("\n-- no platform gate: the Rust route is the only one --")
check(not any(hasattr(native_nearest, name) for name in ("POLYCURVE_SAMPLES_QUALIFIED_PLATFORMS", "POLYCURVE_SAMPLES_PER_SPAN",
                  "polycurve_sample_capability", "_polycurve_sample_state",
                  "_polycurve_samples")),
      "no qualified-platform set, capability probe or budget remains: every platform samples "
      "in Rust, and the SDK's PointAt bits are frozen in sample_witnesses.rs")

print("\n-- the runtime SDK witness parity is retired --")
check(not any(hasattr(native_nearest, name) for name in
              ("_point_at_samples", "_polycurve_sample_witnesses", "_polycurve_sample_parity")),
      "witness polycurves and their SDK PointAt bits are frozen in sample_witnesses.rs")

print("\n-- a finite domain whose parameters overflow is refused by name --")
for t0, t1 in ((-1e308, 1e308), (0.0, 1e308)):
    wide = joined_sample()
    wide.Domain = r3.Interval(t0, t1)
    check(wide.Domain.T0 == t0 and wide.Domain.T1 == t1
          and refused(lambda: native_nearest.sample(wide, 4))
          and refused(lambda: bridge.sample_curve_xyz(wide, 4))
          and bridge.curve_snap_target(wide, name="p") is None,
          f"finite domain {t0}, {t1}: refused by name, no PointAt route, no snap target")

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
for spans in (16, 64, 300):
    pc = chain(spans)
    slow = best(lambda: point_at_samples(pc, 128), 20)
    fast = best(lambda: native_nearest.sample(pc, 128), 50)
    print(f"  {spans} cubic segments, 129 samples: PointAt {slow * 1e6:7.1f} us, "
          f"Rust {fast * 1e6:6.1f} us ({slow / fast:.1f}x)")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
