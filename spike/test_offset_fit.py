#!/usr/bin/env python3
"""Curve Offset in Rust: the host adapter, the Offset command's result and its preview memo.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_offset_fit.py

The whole curve Offset dispatch (classification, exact lines/arcs/polylines/polycurves,
corners, caps, Loose, the free-form fit, the side rule and the result line) is Rust:
native/pure_core/src/curve_offset.rs, tested in native/pure_core/tests/curve_offset.rs and,
for the free-form fit, native/pure_core/tests/offset_fit_host_cases.rs. Python justification:
this suite checks only what the host owns -- converting rhino3dm curves to and from the
`narwhal_pure_core_curve_offset_v1` record, publishing, and the per-command preview memo.
"""
import importlib.util
import math
import os
import sys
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


for name in ("cplane", "nurbs_data", "native_nearest", "bridge", "model", "options",
             "commands"):
    load(name)
native = sys.modules["narwhal3d.native_nearest"]
bridge = sys.modules["narwhal3d.bridge"]
commands = sys.modules["narwhal3d.commands"]
checks = []
Z = (0.0, 0.0, 1.0)
P = r3.Point3d


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def in_plane(curve, distance, normal=Z, corner="Sharp", cap="None"):
    """One Rust offset in the plane of `normal`; a refusal has no curve and names its reason."""
    try:
        objects, warning, exact, deviation, _ = native.curve_offset(
            curve, distance, normal=normal, corner=corner, cap=cap,
            flags=native.OFFSET_RAW_NORMAL | native.OFFSET_TRIM)
    except ValueError as exc:
        return types.SimpleNamespace(curve=None, exact=False, max_deviation=0.0, warning=str(exc))
    return types.SimpleNamespace(curve=objects[0], exact=exact, max_deviation=deviation,
                                 warning=warning)


def true_offset_error(curve, fit, distance, samples=2000):
    """Independent pointwise error against C(t) + distance * unit(Z x T(t))."""
    d, f = curve.Domain, fit.Domain
    worst = 0.0
    for i in range(samples + 1):
        u = i / samples
        t = d.T0 + (d.T1 - d.T0) * u
        p, v = curve.PointAt(t), curve.TangentAt(t)
        length = math.hypot(v.X, v.Y)
        if length == 0.0:
            continue
        q = fit.PointAt(f.T0 + (f.T1 - f.T0) * u)
        worst = max(worst, math.dist((p.X - distance * v.Y / length,
                                      p.Y + distance * v.X / length, p.Z), (q.X, q.Y, q.Z)))
    return worst


def xyz(p):
    return (p.X, p.Y, p.Z)


print("\n-- exact classes come back as their rhino3dm types --")
L = r3.PolylineCurve([P(0, 0, 0), P(10, 0, 0), P(10, 10, 0)])
res = in_plane(L, -1.0, Z, "Sharp")
check(isinstance(res.curve, r3.PolylineCurve) and res.exact
      and [xyz(res.curve.Point(i)) for i in range(3)]
      == [(0.0, -1.0, 0.0), (11.0, -1.0, 0.0), (11.0, 10.0, 0.0)],
      "an L polyline offsets to the exact Sharp polyline")
res = in_plane(L, -1.0, Z, "Round")
segs = [res.curve.SegmentCurve(i) for i in range(res.curve.SegmentCount)] \
    if isinstance(res.curve, r3.PolyCurve) else []
corner = [s for s in segs if not s.IsLinear() and s.TryGetArc(1e-9) is not None]
check(len(segs) == 3 and len(corner) == 1
      and abs(corner[0].TryGetArc(1e-9).Radius - 1.0) < 1e-12,
      "Round joins three segments into one PolyCurve whose corner is an exact r=1 arc")
circle = r3.Circle(P(10, 0, 0), 5.0).ToNurbsCurve()
res = bridge.offset_curve(circle, 2.0)
c = res.curve.TryGetCircle(1e-9) if res.curve is not None else None
check(c is not None and abs(c.Radius - 7.0) < 1e-12 and res.exact,
      "a closed circle offsets OUTWARD to the exact concentric r=7 circle")
res = in_plane(r3.LineCurve(P(0, 0, 0), P(4, 0, 0)), 1.0, cap="Flat")
check(res.curve is not None and res.curve.IsClosed and res.exact,
      "Cap=Flat closes an open offset into one closed curve")
res = in_plane(circle, 1.0, cap="Flat")
check(res.curve is None and res.warning == "Offset: Cap cannot be applied to a closed curve",
      "a cap on a closed curve is refused by name")

print("\n-- free-form fits and their refusals --")
smooth = r3.NurbsCurve.Create(True, 3, [
    P((4 + 0.3 * math.cos(3 * a)) * math.cos(a), (2 + 0.15 * math.sin(2 * a)) * math.sin(a), 0)
    for a in (2 * math.pi * i / 14 for i in range(14))])
for distance in (.25, -.25):
    got = in_plane(smooth, distance, Z)
    check(got.curve is not None and got.curve.IsClosed and got.curve.IsValid and not got.exact
          and got.max_deviation <= 1e-3
          and true_offset_error(smooth, got.curve, distance) <= 1e-3,
          f"a closed cubic at {distance}: a closed valid fit within tolerance")
zigzag = r3.PolylineCurve([P(i, 0.5 * (i % 2), 0) for i in range(1200)])
got = in_plane(zigzag, 0.1, Z)
check(got.curve is not None and got.curve.PointCount == 1200 and got.exact
      and abs(got.curve.Point(600).Y - 0.0 - 0.1 / math.cos(math.atan(0.5))) < 1e-12,
      f"a result larger than the first buffer is fetched again at its size "
      f"({got.curve.PointCount if got.curve else 0} vertices)")
square = r3.NurbsCurve(3, False, 4, 7)
for i, (x, y) in enumerate(((0, 0), (1, 1), (2, 1), (3, 0), (4, 1), (5, 1), (6, 0))):
    square.Points[i] = r3.Point4d(x, y, 0.0, 1.0)
for i, k in enumerate((0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0)):
    square.Knots[i] = k
got = in_plane(square, 0.5, Z, "Chamfer")
check(got.curve is None and "Corner=Chamfer on non-polyline curves is not implemented yet"
      in got.warning, f"Chamfer on a kinked free-form curve is refused by name ({got.warning})")
stuck = r3.NurbsCurve.CreateControlPointCurve(
    [P(0, 0, 0), P(3, 2, 0), P(6, 0, 0), P(6, 0, 0), P(6, 0, 0), P(9, 3, 0), P(12, 1, 0)], 3)
got = in_plane(stuck, 0.3, Z)
check(got.curve is None and got.warning.startswith("free-form offset refused: the curve has a "
                                                   "point where neither derivative"),
      f"three coincident control points (no tangent) are refused by name ({got.warning})")

print("\n-- the command's result line and side --")


class Ctx:
    def __init__(self, geom):
        self.geom, self.added = geom, []

    def selected_objects(self):
        return []

    def geom_by_name(self, name):
        return self.geom if name == "src" else None

    def add_geometry(self, geom, base, layer_index=None):
        self.added.append(geom)
        return None, f"{base} {len(self.added)}"


def execute(geom, distance, side, **opt):
    cmd = commands.OffsetCmd()
    cmd.opt.update(opt)
    cmd.args, cmd._side_point = ["src", distance], side
    cmd._output_layer_explicit = True
    ctx = Ctx(geom)
    message, _ = cmd.execute(ctx)
    return message, ctx.added


msg, added = execute(r3.LineCurve(P(0, 0, 0), P(4, 0, 0)), 1.0, (2.0, -3.0, 0.0))
check(msg == "Created Offset 1 (d=-1, exact)" and len(added) == 1
      and abs(added[0].PointAtStart.Y + 1.0) < 1e-12,
      f"a pick below the line offsets below it ({msg!r})")
msg, added = execute(circle, 2.0, (20.0, 0.0, 0.0))
check(msg == "Created Offset 1 (r=7)", f"a circle reports its new radius ({msg!r})")
msg, added = execute(L, 1.0, None, BothSides=True, Cap="Round")
check(msg == "Created Offset 1 (both sides, Cap=Round)" and len(added) == 1
      and added[0].IsClosed, f"BothSides with a cap is one closed curve ({msg!r})")
msg, added = execute(L, 1.0, (5.0, 3.0, 0.0), Loose=True)
check(msg == "Created Offset 1 and 1 more (d=1, loose)" and len(added) == 2,
      f"Loose breaks a polyline at its corner ({msg!r})")
msg, added = execute(circle, 1.0, None, Cap="Flat")
check(msg == "Offset: Cap cannot be applied to a closed curve" and not added,
      f"a refusal publishes nothing ({msg!r})")

print("\n-- the preview memo: one Rust offset per side, per input and options --")
SOURCE = smooth.Duplicate()


def preview(cmd, cursor):
    cmd.args = ["src"]
    return cmd.preview_curves(lambda n: SOURCE if n == "src" else None, cursor)


cmd = commands.OffsetCmd()
cmd.opt.update(Distance=0.25, Tolerance=1e-3)
before = native._native_offset_calls
outer = preview(cmd, (8.0, 0.0, 0.0))
first = native._native_offset_calls - before
inner = preview(cmd, (0.0, 0.0, 0.0))
check(first == 2 and native._native_offset_calls - before == 2 and outer and inner,
      f"both sides are offset once ({first} calls); a new cursor only picks one")
check(outer and inner and max(math.hypot(x, y) for x, y, _ in outer[0])
      > max(math.hypot(x, y) for x, y, _ in inner[0]), "the cursor's side is the one drawn")
SOURCE.Points[0] = r3.Point4d(SOURCE.Points[0].X + 1.5, SOURCE.Points[0].Y, 0.0, 1.0)
before = native._native_offset_calls
preview(cmd, (8.0, 0.0, 0.0))
check(native._native_offset_calls - before == 2, "an edited source is offset again")
pair = cmd._preview_offset_pair(SOURCE, 0.25)
pair[0].Points[0] = r3.Point4d(999.0, 999.0, 999.0, 1.0)
check(cmd._preview_offset_pair(SOURCE, 0.25)[0].Points[0].X != 999.0,
      "a returned curve is independent: mutating it does not poison the memo")

print("\n-- the library is required: no fallback --")
real_fn, real_env = native._offset_fn, os.environ.get("NARWHAL_PURE_CORE")
native._offset_fn = None
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    in_plane(L, 1.0, Z)
    check(False, "a missing library raises NativeNearestError")
except native.NativeNearestError:
    check(True, "a missing library raises NativeNearestError")
finally:
    native._offset_fn = real_fn
    os.environ["NARWHAL_PURE_CORE"] = real_env
check(not os.path.exists(os.path.join(ROOT, "narwhal3d", "native_offset_corners.py"))
      and not os.path.exists(os.path.join(ROOT, "narwhal3d", "offset.py"))  # retired (#1236)
      and not hasattr(native, "offset_fit")
      and not hasattr(bridge, "cap_offset_curves"),
      "the Python dispatch, its corner adapter and its fit adapter are retired")

print("\n-- qualification: the probe --")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

library = os.environ["NARWHAL_PURE_CORE"]
try:
    identity = gate.probe_pure_core_offset_fit(gate.Path(library))
except ValueError as exc:
    identity = str(exc)
check(identity == gate.PURE_CORE_OFFSET_FIT_IDENTITY,
      "the probe gives the pinned witness fits, and the refusals their pinned statuses")
try:
    gate.probe_pure_core_offset_fit(gate.Path(ROOT) / "no-such-library.so")
    refused = False
except ValueError:
    refused = True
check(refused, "a missing library is refused by the probe")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
