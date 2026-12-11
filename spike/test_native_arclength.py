#!/usr/bin/env python3
"""Arc-length host adapter: live rhino3dm packing of every curve class, named refusals,
the missing library, and rebuild through the Rust route.

The retired `arclength._invert` is frozen in Rust: `arclength_golden.rs` (5315 NURBS
rows) and `arclength_record_frozen.rs` (every curve class, end and outside lengths).
"""
import importlib.util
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


load("units")
native = load("native_arclength")
arclength = load("arclength")
rebuild = load("rebuild")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def cpc(points, degree=3):
    return r3.NurbsCurve.CreateControlPointCurve([r3.Point3d(*p) for p in points], degree)


def outcome(fn):
    try:
        return ("value", fn())
    except Exception as exc:  # noqa: BLE001
        return ("error", type(exc).__name__, str(exc))


P = r3.Point3d
source = cpc([(i * 1.5, math.sin(i * 0.7) * 4, math.cos(i * 0.3)) for i in range(30)])
check(native.available(), f"pure-core library loads ({LIBRARY})")


def poly():
    pc = r3.PolyCurve()
    pc.Append(r3.LineCurve(P(0, 0, 0), P(4, 0, 0)))
    pc.Append(r3.ArcCurve.CreateFromArc(r3.Arc(P(4, 0, 0), P(5, 1, 0), P(6, 0, 0))))
    pc.Append(cpc([(6, 0, 0), (7, -3, 1), (8, -1, 0), (10, 2, 0)]))
    return pc


CURVES = {
    "NurbsCurve": source,
    "ArcCurve": r3.ArcCurve.CreateFromCircle(r3.Circle(P(1, 2, 3), 4.0)),
    "LineCurve": r3.LineCurve(P(0, 0, 0), P(4, 3, 0)),
    "PolylineCurve": r3.PolylineCurve([P(0, 0, 0), P(3, 4, 0), P(3, 4, 5)]),
    "PolyCurve": poly(),
}
for name, curve in CURVES.items():
    before = native._native_calls
    p = arclength.PreparedLength(curve)
    ls = [p.total * k / 7 for k in range(8)]
    ts = p.parameters_at(ls, 1e-9)
    d = curve.Domain
    back = [arclength.length_of(curve, d.T0, t) for t in ts]
    check(native._native_calls == before + 1 and ts[0] == d.T0 and ts[-1] == d.T1
          and all(abs(a - b) <= 1e-8 for a, b in zip(back, ls)),
          f"{name}: inverted in Rust; the lengths at the answers are the lengths asked")
arc = CURVES["ArcCurve"]
p = arclength.PreparedLength(arc)
check(p.total == 8 * math.pi and p._table.exact, "an arc's total is analytic (radius x angle)")
check(p.parameter_at(p.total - 1e-12, 1e-9) == arc.Domain.T1,
      "a length within the tolerance of the end answers the end")

prepared = arclength.PreparedLength(source)
total = prepared.total
for s in (-1.0, total + 1.0, total * 2.0):
    got = outcome(lambda: prepared.parameter_at(s))
    check(got[0] == "error" and got[1] == "ValueError" and "outside the curve" in got[2],
          f"out-of-range length {s:.4g} is refused by name")
check(prepared.parameters_at([total * 0.31]) == prepared.parameters_at([total * 0.31], arclength.default_tolerance()),
      "document tolerance used when none is given")

edited = source.Duplicate()
p = arclength.PreparedLength(edited)
before_edit = p.parameters_at([total * 0.5])
q = edited.Points[3]
edited.Points[3] = r3.Point4d(q.X, q.Y + 3, q.Z, q.W)
check(p.parameters_at([total * 0.5]) == before_edit
      and arclength.PreparedLength(edited).parameters_at([total * 0.5]) != before_edit,
      "a prepared length is a snapshot; a fresh one sees the edit")

flat = r3.NurbsCurve(2, False, 3, 3)
for i, (x, y) in enumerate([(0, 0), (1, 2), (3, 0)]):
    flat.Points[i] = r3.Point4d(x, y, 0, 1)
for i, k in enumerate([0, 0, 1, 1]):
    flat.Knots[i] = k
got = outcome(lambda: arclength.PreparedLength(flat).parameters_at([0.5]))
check(got[0] == "error" and got[1] == "ArcLengthRefused" and "NurbsCurve is not a 3-D curve" in got[2],
      f"a 2-D curve is refused by name: {got[1:]}")

before = native._native_calls
rebuilt = rebuild.rebuild_curve(source, 12, 3)
check(native._native_calls - before >= 1 and rebuilt[0] is not None,
      f"rebuild_curve samples by arc length through Rust ({native._native_calls - before} batches)")

os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    got = outcome(lambda: arclength.PreparedLength(source))
    check(got[0] == "error" and got[1] == "NativeArcLengthError", "a missing library is an error, not a fallback")
    check(not native.available(), "available() reports the missing library")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
