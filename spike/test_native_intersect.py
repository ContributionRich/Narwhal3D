#!/usr/bin/env python3
"""Real-rhino3dm host smoke, adapter routing and named refusals for intersect.

The retired Python recursion's answers are frozen bit for bit in
`native/pure_core/tests/curvex_arc_frozen.rs` (ArcCurves and PolyCurves of arcs),
`curvex_record_witnesses.rs` (polylines, lines, polycurves) and `curvex_host_cases.rs`;
C ABI safety, the 64 KiB thread-stack recursion and closed-form cases live there too.
This suite keeps the `check_pure_core` probes, closed-form smoke through the real SDK,
which export each pair takes, and the refusals by name.
"""
import importlib.util
import math
import os
from pathlib import Path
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



def refused(probe, path):
    try:
        probe(Path(path))
    except ValueError:
        return True
    return False


def refusal(fn, *args):
    """The `CurveIntersectRefused` message `fn(*args)` raises, or None."""
    try:
        fn(*args)
    except native.CurveIntersectRefused as e:
        return str(e)
    return None


def near(p, q, tol=1e-12):
    return math.dist(p, q) <= tol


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

# -- 2. Closed-form smoke through the real SDK, and the export each pair takes --
wave = cpc([(i, math.sin(i * 0.9) * 2, 0) for i in range(12)])
circ = circle((5, 0, 0), 2)
s3 = math.sqrt(3.0)
arc_circle = r3.ArcCurve.CreateFromCircle(r3.Circle(P(0, 0, 0), 2.0))
arc_half = r3.ArcCurve.CreateFromArc(r3.Arc(P(2, 0, 0), P(0, 2, 0), P(-2, 0, 0)))
chord = r3.LineCurve(P(-3, 1, 0), P(3, 1, 0))
joined = r3.PolyCurve()
joined.Append(r3.LineCurve(P(-4, 0, 0), P(-2, 0, 0)))
joined.Append(arc_half.Duplicate())
for label, a, b, route, want in (
    ("NURBS circle x NURBS line", circle((0, 0, 0), 2), line_nurbs((-3, 1, 0), (3, 1, 0)),
     "arrays", [(s3, 1, 0), (-s3, 1, 0)]),
    ("ArcCurve circle x LineCurve", arc_circle, chord, "records", [(s3, 1, 0), (-s3, 1, 0)]),
    ("LineCurve x half ArcCurve", chord, arc_half, "records", [(-s3, 1, 0), (s3, 1, 0)]),
    ("PolyCurve(line, arc) x LineCurve", joined, chord, "records", [(s3, 1, 0), (-s3, 1, 0)]),
):
    before = (native._native_calls, native._native_record_calls)
    got = ix.curve_curve(a, b)
    took = "arrays" if native._native_calls > before[0] else (
        "records" if native._native_record_calls > before[1] else "none")
    ok = took == route and len(got) == len(want) and all(
        near(h.point, w) and near(xyz(a.PointAt(h.t_a)), w, 1e-9)
        and near(xyz(b.PointAt(h.t_b)), w, 1e-9) for h, w in zip(got, want))
    check(ok, f"{label}: {len(got)} closed-form hits through the {route} export")
for label, a, b in (("cubic x circle", wave, circ),
                    ("cubic x ArcCurve", wave, r3.ArcCurve.CreateFromCircle(r3.Circle(P(5, 0, 0), 2))),
                    ("Rectangle x cubic", polyline([(2, -1, 0), (9, -1, 0), (9, 1.5, 0), (2, 1.5, 0), (2, -1, 0)]), wave)):
    got = ix.curve_curve(a, b)
    check(len(got) >= 2 and all(near(xyz(a.PointAt(h.t_a)), h.point, 1e-9)
                                and near(xyz(b.PointAt(h.t_b)), h.point, 1e-9) for h in got),
          f"{label}: {len(got)} hits lie on both curves")

# Overlap first, self-intersection refused.
over_a, over_b = line_nurbs((0, 0, 0), (4, 0, 0)), line_nurbs((1, 0, 0), (6, 0, 0))
before = native._native_calls
ov = ix.curve_curve(over_a, over_b)
check(native._native_calls == before and len(ov) == 1 and ov[0].overlap,
      "overlap found by the overlap test before the recursion")
try:
    ix.curve_curve(wave, wave)
    check(False, "self-intersection (a is b) must raise ValueError")
except ValueError:
    check(True, "self-intersection (a is b) refused")

# A polycurve that fails IsValid only for its own layout (a closed segment) is answered.
loop = r3.PolyCurve()
loop.Append(polyline([(0, 0, 0), (4, 0, 0), (4, 3, 0), (0, 0, 0)]))
loop.Append(r3.LineCurve(P(0, 0, 0), P(-3, 0, 0)))
got = ix.curve_curve(loop, r3.LineCurve(P(2, -1, 0), P(2, 5, 0)))
check(not loop.IsValid and len(got) == 2 and near(got[0].point, (2, 0, 0))
      and near(got[1].point, (2, 1.5, 0)),
      "a polycurve invalid only for a closed segment is intersected")

# -- 3. Named refusals: nothing answers in Rust's place --
check(not any(hasattr(ix, name) for name in
              ("_subdivide", "_base_case", "_newton", "_solve2", "_velocity", "_split_mid",
               "_boxes_overlap", "_is_linear_enough", "_segment_closest", "_dedupe",
               "_native_point_hits")),
      "the Python recursion is retired")
check(not any(hasattr(native, name) for name in
              ("QUALIFIED_PLATFORMS", "POLYLINE_QUALIFIED_PLATFORMS", "capability",
               "polyline_capability", "_polyline_witnesses", "_python_hits")),
      "platform gates and runtime witness parity are retired")
brep_edge = r3.Brep.CreateFromCylinder(r3.Cylinder(r3.Circle(P(1, 0, 0), 3.0), 2.0), True, True).Edges[0]
why = refusal(native.point_hits, chord, brep_edge, 1e-6, 40)
check(why is not None and "BrepEdge" in why, f"a BrepEdge is refused by name: {why}")
try:
    ix.curve_curve(chord, brep_edge)
    check(False, "curve_curve raises on a BrepEdge")
except ValueError as e:
    check(isinstance(e, native.CurveIntersectRefused), "curve_curve raises the refusal (a ValueError)")
broken = r3.NurbsCurve(3, False, 3, 4)
bad_arc = r3.ArcCurve.CreateFromCircle(r3.Circle(P(0, 0, 0), 1e-12))
for label, a in (("invalid NurbsCurve", broken), ("invalid ArcCurve", bad_arc)):
    why = refusal(native.point_hits, a, chord, 1e-6, 40)
    check(why is not None and "not valid" in why, f"{label} refused by name: {why}")
unit_a, unit_b = line_nurbs((0, -1, 0), (0, 1, 0)), line_nurbs((-1, 0, 0), (1, 0, 0))
malformed = {
    "max_depth -1": (unit_a, unit_b, 1e-6, -1),
    "max_depth 65": (unit_a, unit_b, 1e-6, 65),
    "max_depth 2**70": (unit_a, unit_b, 1e-6, 2 ** 70),
    "max_depth 40.5": (unit_a, unit_b, 1e-6, 40.5),
    "max_depth '40'": (unit_a, unit_b, 1e-6, "40"),
    "max_depth None": (unit_a, unit_b, 1e-6, None),
    "tol NaN": (unit_a, unit_b, math.nan, 40),
    "tol inf": (unit_a, unit_b, math.inf, 40),
    "tol 'x'": (unit_a, unit_b, "x", 40),
    "tol None": (unit_a, unit_b, None, 40),
    "point not curve": (P(0, 0, 0), unit_b, 1e-6, 40),
}
calls = (native._native_calls, native._native_record_calls)
check(all(refusal(native.point_hits, *args) for args in malformed.values())
      and (native._native_calls, native._native_record_calls) == calls,
      f"all {len(malformed)} malformed calls refused by name before ctypes")
check(native.point_hits(unit_a, unit_b, 1e-6, 40) == [((0.0, 0.0, 0.0), 1.0, 1.0)],
      "a well-formed call still answers")
os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "no-such-library.so")
try:
    ix.curve_curve(wave, circ)
    check(False, "a missing library raises")
except (native.NativeIntersectError, sys.modules["narwhal3d.native_nearest"].NativeNearestError) as error:
    check("missing" in str(error) or "stale" in str(error) or isinstance(error, native.NativeIntersectError),
          f"a missing library refuses by name ({type(error).__name__})")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY

# Split/Trim closest-point queries have no sampled stand-in: with the native core
# missing they refuse by name instead of answering from a Python sample search.
NearestError = sys.modules["narwhal3d.native_nearest"].NativeNearestError
for label, call in (
        ("closest parameter", lambda: ix._closest_param(wave, (0.5, 3.0, 0.0))),
        ("point distance", lambda: ix._dist_point_to_curve(wave, (0.5, 3.0, 0.0))),
        ("split by cutter", lambda: ix.split_curve_by(wave, [line_nurbs((0.5, -5, 0), (0.5, 5, 0))]))):
    os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "no-such-library.so")
    try:
        call()
        check(False, f"{label}: a missing library raises (no sampled fallback)")
    except (NearestError, native.NativeIntersectError) as error:
        check(True, f"{label}: a missing library refuses by name ({type(error).__name__})")
    finally:
        os.environ["NARWHAL_PURE_CORE"] = LIBRARY
check(not hasattr(ix, "_closest_param_sampled"), "the retired sampled closest-point twin is gone")
check(ix._closest_param(wave, (0.0, 0.0, 0.0)) is not None, "with the library the exact route answers")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
