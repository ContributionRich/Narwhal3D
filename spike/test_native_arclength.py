#!/usr/bin/env python3
"""Arc-length host adapter: live rhino3dm packing of every curve class, named refusals,
the missing library, and rebuild through the Rust route.

The retired Python inversion and its length tables are frozen in Rust:
`arclength_golden.rs` (5315 NURBS rows) and `arclength_record_frozen.rs` (every curve
class, end and outside lengths). The literal lengths here are closed forms.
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
PARABOLA = 4.646783762432936
PARABOLA_HALF = 0.6662928957666069
PARABOLA_TO_0_3 = 0.7226082640993222
source = cpc([(i * 1.5, math.sin(i * 0.7) * 4, math.cos(i * 0.3)) for i in range(30)])
check(native.available(), f"pure-core library loads ({LIBRARY})")

arc = r3.ArcCurve.CreateFromCircle(r3.Circle(P(1, 2, 3), 4.0))
p = native.PreparedLength(arc)
check(p.total == 8 * math.pi, "an arc's total is analytic (radius x angle)")
check(native.length_of(arc) == 25.132741228718345 and abs(p.parameter_at(4 * math.pi) / arc.Domain.T1 - 0.5) < 1e-9,
      "circle of radius 4: length 8 pi, half of it at the middle parameter")

nurbs_circle = r3.Circle(P(1, 2, 0), 5.0).ToNurbsCurve()
check(type(nurbs_circle).__name__ == "NurbsCurve" and native.length_of(nurbs_circle) == 31.41592653589793
      and native.PreparedLength(nurbs_circle).total == 31.41592653589793,
      "a NURBS circle of radius 5 keeps openNURBS's closed form, 10 pi, to the last bit")
bent = r3.PolylineCurve([P(0, 0, 0), P(3, 4, 0), P(3, 4, 12)])
check(abs(native.length_of(bent) - 17.0) < 1e-12, "a bent polyline is not given its chord, 13: 5 + 12")

line = r3.LineCurve(P(1, 2, 3), P(4, 6, 15))
half = native.PreparedLength(line).parameter_at(6.5)
at = line.PointAt(half)
check(native.length_of(line) == 13.0 and math.dist((at.X, at.Y, at.Z), (2.5, 4.0, 9.0)) < 1e-9,
      "line (3, 4, 12): length 13, half of it at the midpoint")

# y = x^2 for x = 2t in [0, 2]: s(x) = x/2 sqrt(1 + 4x^2) + asinh(2x)/4.
parabola = r3.NurbsCurve.Create(False, 2, [P(0, 0, 0), P(1, 0, 0), P(2, 4, 0)])
d = parabola.Domain
half = (native.PreparedLength(parabola).parameter_at(PARABOLA / 2, 1e-9) - d.T0) / (d.T1 - d.T0)
check(abs(native.length_of(parabola) - PARABOLA) < 1e-13 and abs(half - PARABOLA_HALF) < 1e-10,
      f"spline y = x^2: length {PARABOLA}, half of it at {PARABOLA_HALF}")
part = native.length_of(parabola, d.T0, d.T0 + 0.3 * (d.T1 - d.T0))
check(abs(part - PARABOLA_TO_0_3) < 1e-13
      and native.length_of(parabola, d.T0 + 0.3 * (d.T1 - d.T0), d.T0) == part
      and abs(native.length_of(parabola, d.T0 + 0.3 * (d.T1 - d.T0)) + part - PARABOLA) < 1e-13,
      "the part of a spline up to a parameter, in either order, and the rest of it")
got = outcome(lambda: native.length_of(parabola, d.T0, d.T1 + 1.0))
check(got[0] == "error" and got[1] == "ArcLengthRefused" and "the range is outside the curve" in got[2],
      "a range past the end of the curve is refused by name")

cylinder = r3.Cylinder(r3.Circle(2.0), 3.0).ToBrep(True, True)
edges = sorted(round(native.length_of(edge), 12) for edge in cylinder.Edges)
check(edges == [3.0, round(4 * math.pi, 12), round(4 * math.pi, 12)], "the edges of a cylinder are measured")
# A circular edge of radius 2 runs at unit speed; its NURBS form does not, so 3/10 of the
# way round (3/10 of 4 pi) shows whether the range was given in the edge's own parameters.
for edge in cylinder.Edges:
    d = edge.Domain
    whole = d.T1 - d.T0
    parts = [native.length_of(edge, d.T0, d.T0 + f * whole) for f in (0.5, 0.3)]
    want = (6.283185307179586, 3.7699111843077517) if whole > 3.5 else (1.5, 0.9)
    check(all(abs(p - w) < 1e-12 for p, w in zip(parts, want))
          and abs(native.length_of(edge, d.T0 + 0.3 * whole, d.T1) - whole + want[1]) < 1e-12,
          f"half, 3/10 and the last 7/10 of a cylinder edge: {parts}")
    got = outcome(lambda: native.length_of(edge, d.T0, d.T1 + 1.0))
    check(got[0] == "error" and got[1] == "ArcLengthRefused" and "the range is outside the curve" in got[2],
          "a range past the end of an edge is refused by name")
d = nurbs_circle.Domain
check(native.length_of(nurbs_circle, d.T0, d.T1) == 31.41592653589793
      and native.length_of(nurbs_circle, d.T0) == 31.41592653589793
      and native.length_of(nurbs_circle, d.T0 + 1e-13, d.T1) == 31.41592653589793,
      "a range that is the whole circle keeps the closed form, to the last bit")
got = outcome(lambda: native.PreparedLength(cylinder.Edges[0]))
check(got[0] == "error" and got[1] == "ArcLengthRefused" and "BrepEdge" in got[2],
      "a point at a length along an edge is refused by name")

many = cpc([(i, (i * 7) % 5, (i * 3) % 4) for i in range(400)])
check(abs(native.length_of(many) - native.nurbs_length(many)) < 1e-9 * native.length_of(many),
      "a curve with more breaks than the first buffer holds")

prepared = native.PreparedLength(source)
total = prepared.total
for s in (-1.0, total + 1.0, total * 2.0):
    got = outcome(lambda: prepared.parameter_at(s))
    check(got[0] == "error" and got[1] == "ValueError" and "outside the curve" in got[2],
          f"out-of-range length {s:.4g} is refused by name")
check(prepared.parameters_at([total * 0.31]) == prepared.parameters_at([total * 0.31], sys.modules["narwhal3d.units"].document_tolerance()),
      "document tolerance used when none is given")

edited = source.Duplicate()
p = native.PreparedLength(edited)
before_edit = p.parameters_at([total * 0.5])
q = edited.Points[3]
edited.Points[3] = r3.Point4d(q.X, q.Y + 3, q.Z, q.W)
check(p.parameters_at([total * 0.5]) == before_edit
      and native.PreparedLength(edited).parameters_at([total * 0.5]) != before_edit,
      "a prepared length is a snapshot; a fresh one sees the edit")

flat = r3.NurbsCurve(2, False, 3, 3)
for i, (x, y) in enumerate([(0, 0), (1, 2), (3, 0)]):
    flat.Points[i] = r3.Point4d(x, y, 0, 1)
for i, k in enumerate([0, 0, 1, 1]):
    flat.Knots[i] = k
got = outcome(lambda: native.PreparedLength(flat))
check(got[0] == "error" and got[1] == "ArcLengthRefused" and "NurbsCurve: not a 3-D curve" in got[2],
      f"a 2-D curve is refused by name: {got[1:]}")

before = native._native_calls
rebuilt = rebuild.rebuild_curve(source, 12, 3)
check(native._native_calls - before >= 1 and rebuilt[0] is not None,
      f"rebuild_curve samples by arc length through Rust ({native._native_calls - before} batches)")

os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    got = outcome(lambda: native.PreparedLength(source))
    check(got[0] == "error" and got[1] == "NativeArcLengthError", "a missing library is an error, not a fallback")
    check(not native.available(), "available() reports the missing library")
finally:
    os.environ["NARWHAL_PURE_CORE"] = LIBRARY

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
