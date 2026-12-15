#!/usr/bin/env python3
"""Host-adapter NurbsCurve Encode() contract (C-ABI bit/mutation corpus in nurbs_record_host_cases.rs)."""
import array
import importlib.util
import math
import os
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


nd = load("nurbs_data")
native_nearest = load("native_nearest")
native_display = load("native_display")
native_intersect = load("native_intersect")
nearest = load("nearest")
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def per_point(curve):
    cvs = array.array("d")
    for cv in curve.Points:
        cvs.extend((cv.X, cv.Y, cv.Z, cv.W))
    return int(curve.Order), bool(curve.IsRational), array.array("d", curve.Knots.ToList()), cvs


def bits(arrays):
    order, rational, knots, cvs = arrays
    return order, rational, knots.typecode, knots.tobytes(), cvs.typecode, cvs.tobytes()


check(nd.QUALIFIED_PLATFORMS == gate.PURE_CORE_NURBS_RECORD_QUALIFIED_PLATFORMS,
      "the runtime platform set equals the qualification record in check_pure_core")

curves = [
    r3.Circle(r3.Point3d(1, 2, 3), 5.0).ToNurbsCurve(),
    r3.Arc(r3.Point3d(0, 0, 0), r3.Point3d(3, 4, 2), r3.Point3d(7, 1, -1)).ToNurbsCurve(),
    r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 1)).ToNurbsCurve(),
    r3.NurbsCurve.Create(True, 3, [r3.Point3d(math.cos(i), math.sin(i), 0) for i in range(9)]),
    r3.NurbsCurve.Create(False, 5, [r3.Point3d(i, i * i % 7, -i) for i in range(30)]),
]
negzero = r3.NurbsCurve.Create(False, 2, [r3.Point3d(-0.0, 0.0, -0.0), r3.Point3d(1, -0.0, 0),
                                          r3.Point3d(2, 3, -0.0)])
negzero.Knots[0] = -0.0
curves.append(negzero)

before = nd._encoded_reads, nd._point_reads
differ = sum(bits(nd.arrays(c)) != bits(per_point(c)) for c in curves)
check(differ == 0 and nd._encoded_reads - before[0] == len(curves) and nd._point_reads == before[1],
      f"{len(curves)} real rhino3dm curves (rational, periodic, degree 5, -0.0): {differ} differ")

# Platform gate (carried from retired test_pure_core_nurbs_record_gate.py).
real_platform = sys.platform
sys.platform = "win32"
try:
    nd._signature = None
    check(nd.capability().startswith("not qualified on win32"),
          "win32 reports the export as not qualified")
    before = nd._point_reads
    got = nd.arrays(curves[0])
    check(bits(got) == bits(per_point(curves[0])) and nd._point_reads == before + 1,
          "win32 reads point by point even with the export present")
finally:
    sys.platform = real_platform
    nd._signature = None


class Unencodable:
    def __init__(self, curve):
        self._curve = curve
        self.Points, self.Order = curve.Points, curve.Order
        self.IsRational, self.Knots = curve.IsRational, curve.Knots

    def Encode(self):
        raise RuntimeError("no archive")


before = nd._point_reads
got = nd.arrays(Unencodable(curves[1]))
check(nd._point_reads == before + 1 and bits(got) == bits(per_point(curves[1])),
      "a failing Encode() reads point by point, with the same answer")

two_d = r3.NurbsCurve(2, False, 3, 4)
for i in range(4):
    two_d.Points[i] = r3.Point4d(i, i * 0.5, 0.0, 1.0)
for i, k in enumerate((0, 0, 1, 2, 2)):
    two_d.Knots[i] = k
before = nd._point_reads
got = nd.arrays(two_d)
check(nd._point_reads == before + 1 and bits(got) == bits(per_point(two_d)),
      "a 2-D curve's record is refused and read point by point, with the same answer")


def per_point_only(fn):
    real = nd._from_archive
    nd._from_archive = lambda curve: None
    try:
        return fn()
    finally:
        nd._from_archive = real


def through_archive(label, fn):
    before = nd._encoded_reads
    got = fn()
    used = nd._encoded_reads - before
    want = per_point_only(fn)
    check(got is not None and used > 0 and got == want,
          f"{label}: {used} archive read(s), the per-point answer")


curve = curves[4]
other = r3.NurbsCurve.Create(False, 3, [r3.Point3d(-4, -4, 0), r3.Point3d(10, 6, 0),
                                        r3.Point3d(20, -3, 0), r3.Point3d(30, 5, 0)])
through_archive("native_nearest.sample", lambda: native_nearest.sample(curve, 200))


def packed_search():
    packed = native_nearest.pack(curve)
    return [native_nearest.search(packed, p) for p in ((1.0, 2.0, 3.0), (15.0, 2.0, -5.0))]


through_archive("native_nearest.pack + search", packed_search)
through_archive("nearest.near_point (Rust search)",
                lambda: nearest.near_point(curve, (10.0, -2.0, 5.0), nearest.NearCache(curve)))
through_archive("native_display.display_samples", lambda: native_display.display_samples(curve, 0.01))
through_archive("native_intersect.point_hits", lambda: native_intersect.point_hits(curve, other, 1e-6, 40))

bridge = load("bridge")


def legacy_control_points(curve):
    pts = curve.Points
    n = max(0, len(pts) - bridge._periodic_wrap(curve))
    out = []
    for j in range(n):
        cp = pts[j]
        w = getattr(cp, "W", 1.0) or 1.0
        out.append((cp.X / w, cp.Y / w, cp.Z / w))
    return out


def as_bits(points):
    return [struct.pack("<3d", *p) for p in points]


grip_curves = [c for c in curves if c.IsValid]
periodic = [c for c in grip_curves if c.IsPeriodic]
before = nd._encoded_reads
differ = sum(as_bits(bridge.control_points(c)) != as_bits(legacy_control_points(c))
             for c in grip_curves)
check(differ == 0 and nd._encoded_reads - before == len(grip_curves) and periodic,
      f"{len(grip_curves)} NurbsCurves ({len(periodic)} periodic): {differ} grip lists differ")

joined = r3.PolyCurve()
for piece in (r3.NurbsCurve.Create(False, 3, [r3.Point3d(0, 0, 0), r3.Point3d(1, 2, 0),
                                              r3.Point3d(3, 2, 0), r3.Point3d(4, 0, 0)]),
              r3.LineCurve(r3.Point3d(4, 0, 0), r3.Point3d(6, -1, 0)),
              r3.Arc(r3.Point3d(6, -1, 0), r3.Point3d(7, 0.5, 0), r3.Point3d(8, -1, 0)).ToNurbsCurve()):
    joined.Append(piece)
leaves = bridge._polycurve_leaves(joined)
want = [legacy_control_points(leaf) if isinstance(leaf, r3.NurbsCurve)
        else bridge._leaf_points(leaf) for leaf in leaves]
check(leaves and [as_bits(bridge._leaf_points(leaf)) for leaf in leaves]
      == [as_bits(points) for points in want] and len(bridge.control_points(joined)) > 0,
      "a joined curve's NURBS leaves (one rational) give the per-point grips, bit for bit")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
