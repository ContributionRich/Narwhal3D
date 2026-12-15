#!/usr/bin/env python3
"""Free-form offsets fitted in Rust: the host adapter and its refusals.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_offset_fit.py

`offset._compact_offset` hands a free-form `NurbsCurve`'s `Encode()` record to Rust
(native/pure_core/src/offset.rs and offset_boundary.rs, through `native_nearest.offset_fit`).
That is the only route: the Python twin is retired, and its answers on every curve this
suite used to compare (250 random curves and the fixtures) are frozen, bit for bit, in
native/pure_core/tests/offset_fit_host_cases.rs. This suite checks what only the host can:
the adapter builds the fit Rust returns (including one larger than its first buffers), each
refusal reaches the Offset command by name and is never fitted another way, and a missing
library is an error, not a fallback.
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


for name in ("cplane", "nurbs_data", "native_nearest", "offset"):
    load(name)
native = sys.modules["narwhal3d.native_nearest"]
off = sys.modules["narwhal3d.offset"]
checks = []
Z = (0.0, 0.0, 1.0)
P = r3.Point3d


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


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


def routed(curve, distance, tolerance):
    before = native._native_offset_calls
    result = off._compact_offset(curve, distance, Z, tolerance)
    return result, native._native_offset_calls == before + 1


print("\n-- fits: the adapter builds the curve Rust returns --")
smooth = r3.NurbsCurve.Create(True, 3, [
    P((4 + 0.3 * math.cos(3 * a)) * math.cos(a), (2 + 0.15 * math.sin(2 * a)) * math.sin(a), 0)
    for a in (2 * math.pi * i / 14 for i in range(14))])
for distance in (.25, -.25):
    got, by_rust = routed(smooth, distance, 1e-3)
    check(by_rust and got.curve is not None and got.curve.IsClosed and got.curve.IsValid
          and got.max_deviation <= 0.8e-3
          and true_offset_error(smooth, got.curve, distance) <= 1e-3,
          f"a closed cubic at {distance}: a closed valid fit within tolerance, from Rust")
stalled = r3.NurbsCurve.CreateControlPointCurve(
    [P(0, 0, 0), P(0, 0, 0), P(4, 3, 0), P(9, -1, 0), P(13, 2, 0)], 3)
got, by_rust = routed(stalled, 0.4, 1e-3)
check(by_rust and got.curve is not None and got.warning == ""
      and true_offset_error(stalled, got.curve, 0.4) <= 1e-3,
      "a zero first derivative at the start takes the l'Hopital tangent and is fitted in Rust")
zigzag = r3.NurbsCurve(3, False, 4, 181)
at, heading = (0.0, 0.0), 0.0
zigzag.Points[0] = r3.Point4d(0.0, 0.0, 0.0, 1.0)
for piece in range(60):
    heading += math.radians(0.4 if piece % 2 == 0 else -0.4)
    for j in range(3):
        at = (at[0] + math.cos(heading), at[1] + math.sin(heading))
        zigzag.Points[3 * piece + j + 1] = r3.Point4d(at[0], at[1], 0.0, 1.0)
for i in range(183):
    zigzag.Knots[i] = float((i + 3) // 3 - 1)
got, by_rust = routed(zigzag, 1.0, 0.05)
check(by_rust and got.curve is not None and len(got.curve.Points) > native.OFFSET_MAX_FIT_CVS
      and got.curve.IsValid and len(got.curve.Knots) == len(got.curve.Points) + 2
      and true_offset_error(zigzag, got.curve, 1.0) <= 0.05,
      f"a fit larger than the first buffers ({len(got.curve.Points) if got and got.curve else 0} "
      "controls) is fetched again at its size")

print("\n-- refusals reach the command by name, and nothing else is fitted --")
wave = r3.NurbsCurve.CreateControlPointCurve(
    [P(i * 10.0, math.sin(i * 0.6) * 8.0, 0.0) for i in range(12)], 3)
got, by_rust = routed(wave, 1.0, 1e-300)
check(got is None and by_rust, "an unreachable tolerance is no compact fit, decided in Rust")
square = r3.NurbsCurve(3, False, 4, 7)
for i, (x, y) in enumerate(((0, 0), (1, 0), (2, 0), (3, 0), (3, 1), (3, 2), (3, 3))):
    square.Points[i] = r3.Point4d(x, y, 0.0, 1.0)
for i, k in enumerate((0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0)):
    square.Knots[i] = k
got, by_rust = routed(square, 0.5, 1e-3)
check(by_rust and got.curve is None and got.warning == off._BOUNDARY_REFUSAL,
      "a right-angle corner is refused in Rust with the boundary warning")
corner = r3.NurbsCurve.CreateControlPointCurve(
    [P(0, 0, 0), P(3, 2, 0), P(6, 0, 0), P(6, 0, 0), P(6, 0, 0), P(9, 3, 0), P(12, 1, 0)], 3)
got, by_rust = routed(corner, 0.3, 1e-3)
check(by_rust and got is not None and got.curve is None and got.warning == native.OFFSET_DECLINED,
      "three coincident control points (no tangent from either derivative) are refused by name")
real_polygon = off._offset_control_polygon_approx


def no_polygon(*args, **kwargs):
    raise AssertionError("a named refusal reached the control-polygon fit")


off._offset_control_polygon_approx = no_polygon
try:
    result = off.curve_offset(corner, 0.3, Z, "Sharp", 1e-3)
    check(result.curve is None and result.warning == native.OFFSET_DECLINED,
          "the Offset command reports that refusal and never fits it another way")
except AssertionError as exc:
    check(False, str(exc))
finally:
    off._offset_control_polygon_approx = real_polygon
check(off._compact_offset(r3.NurbsCurve.CreateControlPointCurve(
          [P(0, 0, 0), P(2, 3, 0), P(5, 0, 0)], 1), 1.0, Z, 1e-3) is None,
      "a degree-1 curve is not a compact offset, as before")
try:
    native.offset_fit(wave, 0.0, Z, 1e-3)
    check(False, "a zero distance is refused before the export")
except ValueError:
    check(True, "a zero distance is refused before the export")

print("\n-- the library is required: no fallback --")
real_fn, real_env = native._offset_fn, os.environ.get("NARWHAL_PURE_CORE")
native._offset_fn = None
os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
try:
    off._compact_offset(wave, 1.0, Z, 1e-3)
    check(False, "a missing library raises NativeNearestError")
except native.NativeNearestError:
    check(True, "a missing library raises NativeNearestError")
finally:
    native._offset_fn = real_fn
    os.environ["NARWHAL_PURE_CORE"] = real_env
check(not hasattr(off, "_python_compact_offset") and not hasattr(native, "_offset_parity")
      and not hasattr(native, "OFFSET_QUALIFIED_PLATFORMS"),
      "the Python twin, its parity witnesses and its platform gate are retired")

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
