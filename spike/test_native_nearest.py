#!/usr/bin/env python3
"""Real-rhino3dm host smoke, adapter routing, refusal and qualification checks for nearest.

Computational corpora, polyline/batch ABI safety, and callback transcripts live in
`native/pure_core/tests/{nurbs_golden,nearest25_golden,nearest_host_cases}.rs`.
This trimmed host suite keeps actual-SDK packing, analytic/osnap/overlap routing,
owned callback/snapshot boundaries, and `scripts/check_pure_core.py` probe checks.
Line, arc, polyline and poly curves are searched from their Encode() record in Rust
(`native/pure_core/tests/nearest_record_golden.rs` holds the SDK comparison); no
per-evaluation SDK callback and no polyline platform/parity gate remains for them.
"""
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
from unittest.mock import patch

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
native = load("native_nearest")
nearest = load("nearest")
osnap = load("osnap")
ix = load("intersect")
P = r3.Point3d
TOL = 0.01
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def fields(r):
    return (r.t, tuple(r.point), r.distance, r.method, r.at_end, r.ambiguous)


def cpc(pts, deg=3):
    return r3.NurbsCurve.CreateControlPointCurve([P(*p) for p in pts], deg)


def refused(probe, path):
    try:
        probe(Path(path))
    except ValueError:
        return True
    return False


# -- 1. Library probes (batch + polyline nearest qualification contracts) --
check(native.available(), f"pure-core library loads ({LIBRARY})")
LIBM = next((p for p in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(p)), None)
for label, probe, expected_id in (
    ("nearest_batch", gate.probe_pure_core_nearest_batch, gate.PURE_CORE_NEAREST_BATCH_IDENTITY),
    ("polyline_nearest", gate.probe_pure_core_polyline_nearest, gate.PURE_CORE_POLYLINE_NEAREST_IDENTITY),
):
    check(Path(LIBRARY).is_file() and probe(Path(LIBRARY)) == expected_id, f"probe {label} matches pinned identity")
    check(refused(probe, ROOT / "no-such-library.so"), f"probe {label} refuses missing library")
    if sys.platform == "linux" and LIBM:
        check(refused(probe, LIBM), f"probe {label} refuses libm without export")

# -- 2. Real-rhino3dm packing, snapshot ownership, analytic & osnap smoke --
line_c = r3.LineCurve(P(0, 0, 0), P(10, 3, 1))
circle = r3.Circle(P(1, 2, 0), 5.0).ToNurbsCurve()
cubic12 = cpc([(i, math.sin(i) * 3, 0.2 * i) for i in range(12)])
rat = cpc([(0, 0, 0), (2, 6, 0), (7, 5, 2), (10, 0, 0)])
rat.Points[1] = r3.Point4d(6.0, 18.0, 0.0, 3.0)
rat.Points[2] = r3.Point4d(2.8, 2.0, 0.8, 0.4)
poly = r3.PolylineCurve([P(2, -1, 0), P(9, -1, 0), P(9, 1.5, 0), P(2, 1.5, 0), P(2, -1, 0)])
pc = r3.PolyCurve()
pc.Append(r3.LineCurve(P(0, 0, 0), P(4, 0, 0)))
pc.Append(r3.Arc(P(4, 0, 0), P(6, 2, 0), P(8, 0, 0)).ToNurbsCurve())

for name, curve in (("circle", circle), ("cubic12", cubic12), ("rational", rat)):
    packed = native.pack(curve)
    check(list(packed.knots) == list(curve.Knots.ToList())
          and list(packed.cvs) == [v for cp in curve.Points for v in (cp.X, cp.Y, cp.Z, cp.W)]
          and packed.order == curve.Order and packed.rational == curve.IsRational
          and packed.closed == curve.IsClosed, f"{name}: homogeneous SDK framing")

edited = rat.Duplicate()
old_pack = native.pack(edited)
snap = tuple(old_pack.cvs)
cp1 = edited.Points[1]
edited.Points[1] = r3.Point4d(cp1.X + 1, cp1.Y, cp1.Z, cp1.W)
check(tuple(old_pack.cvs) == snap and tuple(native.pack(edited).cvs) != snap,
      "packed NURBS owns snapshot across control-point edits")

ccache = nearest.NearCache(circle)
check(ccache.primitive is not None and ccache.primitive[0] == "circle", "circle recognised once")
on_axis = nearest.closest_point_on_curve(circle, (1.0, 2.0, 7.0), TOL)
check(on_axis.ambiguous and on_axis.t == circle.Domain.T0
      and nearest.near_point(circle, (1.0, 2.0, 7.0), ccache, TOL) == on_axis.point,
      "circle on-axis query is ambiguous domain start")

# Literal answers worked out by hand: (query, t, point, distance, method, at_end).
quarter = r3.ArcCurve.CreateFromArc(r3.Arc(P(5, 0, 0), P(3, 4, 0), P(0, 5, 0)))
uneven = cpc([(0, 0, 0), (1, 0, 0), (2, 0, 0), (10, 0, 0)])  # straight, x = 3t + 7t^3
parabola = cpc([(-1, 1, 0), (0, -1, 0), (1, 1, 0)], 2)      # y = x^2, x = 2t - 1
straight = r3.LineCurve(P(1, 1, 0), P(5, 4, 0))
straight.Domain = r3.Interval(0, 5)
ring = r3.ArcCurve.CreateFromCircle(r3.Circle(P(1, 2, 0), 5.0))
ring.Domain = r3.Interval(0, 4)                             # a quarter turn per unit
for label, curve, query, t, point, distance, method, at_end in (
    ("line foot", straight, (2.6, 2.2, 7), 2, (2.6, 2.2, 0), 7, "line", False),
    ("line past its end", straight, (13, 10, 0), 5, (5, 4, 0), 10, "line", True),
    ("line with uneven spacing", uneven, (2.375, 3, 0), 0.5, (2.375, 0, 0), 3, "line", False),
    ("circle", ring, (1, 14, 5), 1, (1, 7, 0), math.sqrt(74), "circle", False),
    ("circle at its seam", ring, (9, 2, 0), 0, (6, 2, 0), 3, "circle", False),
    ("arc", quarter, (6, 8, 0), None, (3, 4, 0), 5, "arc", False),
    ("arc past its end", quarter, (-3, 9, 0), quarter.Domain.T1, (0, 5, 0), 5, "arc", True),
    ("spline (normal at x = 1/2)", parabola, (2.5, -1.75, 0), 0.75, (0.5, 0.25, 0),
     math.sqrt(8), "nurbs", False),
):
    for route in (nearest.closest_point_on_curve(curve, query, TOL),
                  nearest.PreparedCurve(curve).closest(query, TOL)):
        check(route.method == method and route.at_end == at_end and not route.ambiguous
              and math.dist(route.point, point) < 1e-9 and abs(route.distance - distance) < 1e-9
              and (t is None or abs(route.t - t) < 1e-8), f"literal closest point: {label}")
    check(math.dist(nearest.near_point(curve, query, nearest.NearCache(curve), TOL), point) < 1e-9,
          f"literal Near point: {label}")
check(native.accept((3, 4, 0), (0, 0, 0), (0, 0, 12), 5.0) == (True, 13.0)
      and native.accept((3, 4, 0), (0, 0, 0), (0, 0, 12), 4.9) == (False, 13.0),
      "the adapter reports whether the target was reached")
with patch.object(native, "search", wraps=native.search) as searched:
    nearest.closest_point_on_curve(straight, (2.6, 2.2, 7), TOL)
    check(searched.call_count == 1 and math.dist(searched.call_args.args[1], (2.6, 2.2, 0)) < 1e-9,
          "the search looks for the line's own target")
with patch.object(native, "accept", side_effect=lambda f, t, q, tol: (False, math.dist(f, q))):
    out = nearest.closest_point_on_curve(straight, (2.6, 2.2, 7), TOL)
    check(out.method == "nurbs" and math.dist(out.point, (2.6, 2.2, 0)) < 1e-9,
          "a target the search did not reach is dropped for the original point")
for bad in ((math.nan, 0, 0), (0, math.inf, 0), (1e308, 0, 0)):
    for ask in (lambda: nearest.closest_point_on_curve(ring, bad),
                lambda: nearest.near_point(ring, bad, nearest.NearCache(ring))):
        try:
            ask()
            check(False, f"circle query {bad} must refuse")
        except native.NearestInputError:
            pass
check(True, "nonfinite and overflowing circle queries refuse by name")

st = osnap.SnapTarget(points=[(0, 0, 0), (10, 3, 0)], curve=cubic12)
before = native._native_calls
p1 = osnap._refine_near(st, (4.0, 1.0, 0.0))
check(native._native_calls > before and st._near is not None
      and p1 == nearest.closest_point_on_curve(cubic12, (4.0, 1.0, 0.0)).point,
      "osnap Near uses native route and caches curve")
check(nearest.near_point(pc, (5.0, 1.0, 0.0), nearest.NearCache(pc), TOL)
      == nearest.closest_point_on_curve(pc, (5.0, 1.0, 0.0), TOL).point,
      "PolyCurve uses native search on its record")

for name, curve in (
    ("ArcCurve arc", r3.ArcCurve.CreateFromArc(r3.Arc(P(1, 0, 0.5), P(3, 2.5, 0), P(6, -1, 1)))),
    ("ArcCurve circle", r3.ArcCurve.CreateFromCircle(r3.Circle(P(-2, 1, 0), 3.5))),
):
    packed = native.pack(curve)
    before, callbacks = native._native_record_calls, native._native_callback_calls
    native.search(packed, (0.0, 0.0, 0.0))
    check(isinstance(packed, native.RecordCurve)
          and native._native_record_calls == before + 1
          and native._native_callback_calls == callbacks,
          f"{name}: routes through Rust record with no SDK callback")

# -- 3. PreparedCurve batch, platform gating & polyline routing/overlap --
check(native.BATCH_QUALIFIED_PLATFORMS == gate.PURE_CORE_BATCH_QUALIFIED_PLATFORMS == frozenset({"linux"}),
      "batch qualified platforms match check_pure_core")
prep_c = nearest.PreparedCurve(cubic12)
pts = [(1.0, 2.0, 0.0), (5.0, -1.0, 0.0)]
with patch.object(native.sys, "platform", "win32"):
    native._many_signature = None
    check(native.batch_capability().startswith("not qualified on win32")
          and native.search_many(prep_c._packed, pts) is None
          and native.search(prep_c._packed, pts[0]) is not None
          and [fields(c) for c in prep_c.closest_many(pts)] == [fields(prep_c.closest(q)) for q in pts],
          "win32 disables batch and routes through scalar")
native._many_signature = None

before, callbacks = native._native_record_calls, native._native_callback_calls
edge = r3.LineCurve(P(3, -1, 0), P(8, -1, 0))
ov = ix._detect_overlap(edge, poly, 1e-6)
check(ov is not None and native._native_record_calls > before
      and native._native_callback_calls == callbacks,
      "overlap test on Rectangle uses the Rust record route with no SDK callback")
check(not hasattr(native, "POLYLINE_QUALIFIED_PLATFORMS") and not hasattr(native, "polyline_capability"),
      "the polyline qualification route is retired")

coincident = r3.PolylineCurve([P(0, 0, 0), P(1, 0, 0), P(1, 0, 0), P(2, 1, 0)])
check(isinstance(native.pack(poly), native.RecordCurve) and native.pack(poly).record
      and not coincident.IsValid and type(native.pack(coincident)) is native.CallbackCurve,
      "valid polyline carries record; invalid coincident polyline falls back to callbacks")
before = native._native_record_calls
nearest.closest_point_on_curve(line_c, (4.0, 1.0, 0.0))
check(native._native_record_calls == before + 1, "LineCurve is searched from its record too")

# -- 4. Host callback identity, refusals, resource bounds & owned snapshots --
failure = LookupError("SDK identity must survive C")
class FailingCurve:
    Domain, Knots, SpanCount, IsClosed = r3.Interval(0, 1), None, 1, False
    def PointAt(self, t): raise failure
try:
    native.search(native.pack(FailingCurve()), (0, 0, 0))
    check(False, "callback exception identity must propagate")
except LookupError as exc:
    check(exc is failure, "SDK callback exception identity survives C")

for abi in (1, 999):
    fake = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda a=abi: a)
    with patch.object(native, "_curve_cache", None), patch.object(native.ctypes, "CDLL", return_value=fake):
        try:
            native._required_bindings()
            check(False, f"wrong ABI {abi} must raise")
        except native.NativeNearestError:
            check(True, f"wrong ABI {abi} explicitly raises NativeNearestError")

with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-such-library.so")):
    for label, fn in (
        ("closest_point_on_curve", lambda: nearest.closest_point_on_curve(cubic12, (4.0, 1.0, 0.0))),
        ("PreparedCurve", lambda: nearest.PreparedCurve(cubic12)),
    ):
        try:
            fn()
            check(False, f"missing library must refuse {label}")
        except native.NativeNearestError:
            check(True, f"missing library refuses {label} without Python replay")

unit_line = r3.LineCurve(P(0, 0, 0), P(1, 0, 0))
unit_nurbs = unit_line.ToNurbsCurve()
with patch.object(native, "_nearest_binding", return_value=lambda *a: -1):
    try:
        native.search(native.pack(unit_nurbs), (0.5, 0.0, 0.0))
        check(False, "protocol -1 must raise NativeNearestError")
    except native.NativeNearestError:
        check(True, "protocol -1 raises NativeNearestError")

for target in ((math.nan, 0, 0), (0, math.inf, 0), (1e308, 0, 0)):
    for c in (unit_line, unit_nurbs):
        try:
            native.search(native.pack(c), target)
            check(False, f"nonfinite {target} must refuse")
        except native.NearestInputError:
            pass
check(True, "nonfinite/overflow targets raise NearestInputError on callback and NURBS")

with patch.object(native, "BATCH_QUALIFIED_PLATFORMS", frozenset()):
    before_enc = unit_nurbs.Encode()
    try:
        nearest.PreparedCurve(unit_nurbs).closest_many([(1e308, 0.0, 0.0)])
        check(False, "unqualified batch overflow must raise NearestInputError")
    except native.NearestInputError:
        check(unit_nurbs.Encode() == before_enc, "unqualified batch overflow is typed refusal")

bad_nurbs = r3.NurbsCurve(3, False, 4, 8)
for i, pt in enumerate(((0,0,0),(1,3,0),(2,-2,1),(4,2,0),(5,-1,2),(7,3,1),(8,0,0),(9,2,-1))):
    bad_nurbs.Points[i] = r3.Point4d(*pt, 1.0)
for i, k in enumerate((0,0,0,0,0.4,1.1,3,3,3,3)):
    bad_nurbs.Knots[i] = k
try:
    native.search(native.CallbackCurve(bad_nurbs), (2.597081784348423, -0.2094045502309657, -0.2480143898458369))
    check(False, "invalid SDK derivatives must refuse")
except native.NearestInputError:
    check(not bad_nurbs.IsValid, "invalid SDK derivatives raise NearestInputError")

class HugeSpans:
    Domain, Knots, SpanCount, IsClosed = r3.Interval(0, 1), None, 20001, False
for label, fn in (
    ("span_count>20000", lambda: native.pack(HugeSpans())),
    ("targets>100000", lambda: nearest.PreparedCurve(unit_nurbs).closest_many(((0, 0, 0) for _ in range(100001)))),
    ("bad PackedCurve", lambda: native.PackedCurve(4, [0] * 6, [0] * 13, False, False)),
):
    try:
        fn()
        check(False, f"resource bound {label} must refuse")
    except native.NearestInputError:
        check(True, f"resource bound {label} refused with NearestInputError")

snap_line = r3.LineCurve(P(0, 0, 0), P(1, 0, 0))
prep_line = nearest.PreparedCurve(snap_line)
before_f = fields(prep_line.closest((0.5, 2, 0)))
snap_line.Domain = r3.Interval(20, 21)
check(fields(prep_line.closest((0.5, 2, 0))) == before_f
      and fields(nearest.closest_point_on_curve(snap_line, (0.5, 2, 0))) != before_f,
      "PreparedCurve owns non-NURBS snapshot across Domain edits")
check(not hasattr(nearest, "_newton") and not hasattr(nearest, "_seed_params")
      and callable(nearest.closest_point_on_surface)
      and not any(hasattr(nearest, name) for name in (
          "_analytic_target", "_circle_target", "_arc_target", "_line_target", "_radial_length",
          "_search_target", "_search", "_curve_distance", "_is_general_nurbs")),
      "no Python curve search or target arithmetic; surface nearest intact")

failed = sum(not ok for ok, _ in checks)
print(f"\n{len(checks) - failed}/{len(checks)} passed")
raise SystemExit(1 if failed else 0)
