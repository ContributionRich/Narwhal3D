#!/usr/bin/env python3
"""Host adapter for the Rust curve display tessellation (`native_display`).

Rust is the only route for every curve class. The retired Python route's answers are
frozen in native/pure_core/tests/nurbs_golden.rs (NURBS) and
native/pure_core/tests/display_record_frozen.rs (ArcCurve, LineCurve, PolylineCurve,
PolyCurve and NURBS through the record); this checks the real rhino3dm framing, the
routing of each class, the buffer refetch, the named refusals and the missing library.

  NARWHAL_PURE_CORE=$PWD/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so \\
      tools/blender-patched/5.2/python/bin/python3.13 spike/test_native_display_samples.py
"""
import importlib.util
import logging
import math
import os
import sys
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


native = load("native_display")
bridge = load("bridge")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


P = r3.Point3d


def zigzag(n):
    return r3.NurbsCurve.CreateControlPointCurve(
        [P(i * 0.7, (1.5 if i % 2 else -1.5) * (1 + 0.1 * i), 0.05 * i) for i in range(n)], 3)


def joined():
    pc = r3.PolyCurve()
    pc.Append(r3.LineCurve(P(0, 0, 0), P(3, 0, 0)))
    pc.Append(r3.ArcCurve.CreateFromArc(r3.Arc(P(3, 0, 0), P(4, 1, 0.5), P(5, 0, 0))))
    pc.Append(r3.NurbsCurve.CreateControlPointCurve([P(5, 0, 0), P(6, 2, 0), P(8, -1, 1), P(9, 0, 0)], 3))
    return pc


def on_curve(curve, samples):
    """Every vertex lies at its own parameter, the first and last at the domain ends."""
    params, points = samples
    d = curve.Domain
    if not params or params[0] != d.T0 or params[-1] != d.T1 or len(params) != len(points):
        return False
    size = max(1.0, curve.GetBoundingBox().Diagonal.Length())
    for t, p in zip(params, points):
        q = curve.PointAt(t)
        if math.dist(p, (q.X, q.Y, q.Z)) > 1e-12 * size:
            return False
    return True


CURVES = {
    "NurbsCurve (cubic)": zigzag(12),
    "NurbsCurve (circle)": r3.Circle(P(1, 2, 0), 5.0).ToNurbsCurve(),
    "ArcCurve (tilted arc)": r3.ArcCurve.CreateFromArc(r3.Arc(P(0, 0, 0), P(3, 4, 2), P(7, 1, -1))),
    "ArcCurve (circle)": r3.ArcCurve.CreateFromCircle(r3.Circle(P(1, 1, 1), 3.0)),
    "LineCurve": r3.LineCurve(P(0, 0, 0), P(4, 1, 2)),
    "PolylineCurve": r3.PolylineCurve([P(0, 0, 0), P(3, 4, 0), P(6, 0, 1)]),
    "PolyCurve (line, arc, cubic)": joined(),
}

check(native.available(), f"the pure-core library loads ({LIBRARY})")
print("\n-- every curve class is tessellated in Rust --")
for name, curve in CURVES.items():
    before = native._native_calls
    tol = bridge.display_tolerance(curve)
    got = native.display_samples(curve, tol)
    check(on_curve(curve, got) and native._native_calls == before + 1,
          f"{name}: {len(got[0])} vertices, on the curve, ends exact")
arc = CURVES["ArcCurve (circle)"]
check(len(native.display_samples(arc, 1e-4)[0]) > len(native.display_samples(arc, 1e-1)[0]),
      "a finer tolerance draws an arc with more vertices")
line = CURVES["LineCurve"]
check(native.display_samples(line, 0.01)[0] == [line.Domain.T0, line.Domain.T1],
      "a straight LineCurve is one segment")
tagged = CURVES["ArcCurve (tilted arc)"].Duplicate()
tagged.SetUserString("NarwhalAI.Component", "part")
check(native.display_samples(tagged, 0.01) == native.display_samples(CURVES["ArcCurve (tilted arc)"], 0.01),
      "a user string on the curve does not change its samples")

edited = zigzag(6)
original = native.display_samples(edited, 0.01)
cp = edited.Points[1]
edited.Points[1] = r3.Point4d(cp.X + 2, cp.Y, cp.Z, cp.W)
changed = native.display_samples(edited, 0.01)
check(changed != original and on_curve(edited, changed),
      "control-point edits are repacked; earlier sample lists stay snapshots")

print("\n-- buffers past the first call are refetched at their size --")
big = zigzag(400)
before = native._native_calls
got = native.display_samples(big, 1e-5)
check(len(got[0]) > native._FIRST_CAPACITY and on_curve(big, got) and native._native_calls == before + 1,
      f"a NurbsCurve of {len(got[0])} vertices")
fine = r3.ArcCurve.CreateFromCircle(r3.Circle(P(0, 0, 0), 1e4))
got = native.display_samples(fine, 1e-5)
check(len(got[0]) > native._FIRST_CAPACITY and on_curve(fine, got),
      f"an ArcCurve of {len(got[0])} vertices (the record export)")

print("\n-- refusals are named, and the display draws nothing for them --")
for name, curve in (("NurbsCurve", CURVES["NurbsCurve (cubic)"]), ("PolyCurve", joined())):
    try:
        native.display_samples(curve, float("nan"))
        check(False, f"{name}: a NaN tolerance is refused")
    except native.DisplaySamplesRefused as exc:
        check(name in str(exc) and "not drawn" in str(exc), f"{name}: a NaN tolerance is refused: {exc}")
try:
    native.display_samples(r3.Point(P(1, 2, 3)), 0.01)
    check(False, "a Point is refused")
except native.DisplaySamplesRefused as exc:
    check("Point" in str(exc), f"a non-curve is refused by name: {exc}")


class Seen(logging.Handler):
    def __init__(self):
        super().__init__()
        self.messages = []

    def emit(self, record):
        self.messages.append(record.getMessage())


seen = Seen()
logging.getLogger("narwhal3d.display").addHandler(seen)
check(bridge._display_samples(joined(), float("nan")) == ([], [])
      and "PolyCurve" in (bridge.last_curve_display_refusal() or "")
      and any("PolyCurve" in m for m in seen.messages),
      "bridge._display_samples draws nothing for a refused curve, logs it and keeps the reason")

print("\n-- the display path uses it --")
curve = CURVES["PolyCurve (line, arc, cubic)"].Explode()[1]
tol = bridge.display_tolerance(curve)
want = native.display_samples(curve, tol)
before = native._native_calls
check(bridge._curve_display_points(curve, tol) == want[1] and native._native_calls == before + 1,
      "_curve_display_points draws an exploded arc segment through Rust")
before = native._native_calls
poly = CURVES["PolylineCurve"]
check(bridge.curve_display_segments(poly) == len(native.display_samples(poly, bridge.CURVE_CHORD_TOL)[0]) - 1
      and native._native_calls == before + 2,
      "curve_display_segments counts a PolylineCurve's samples through Rust")
before_stitch = native._stitch_calls
pc = CURVES["PolyCurve (line, arc, cubic)"]
pc_pts = bridge._curve_display_points(pc, bridge.display_tolerance(pc))
check(len(pc_pts) >= 2 and native._stitch_calls == before_stitch + 1,
      "_curve_display_points stitches PolyCurve segments through Rust")

print("\n-- a missing library is an error, not a fallback --")
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    try:
        native.display_samples(CURVES["LineCurve"], 0.01)
        check(False, "a missing library raises NativeDisplayError")
    except native.NativeDisplayError as exc:
        check("no-such-library" in str(exc), "a missing library raises NativeDisplayError")
    check(not native.available(), "available() reports the missing library")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY
check(native.available(), "the library is found again")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
