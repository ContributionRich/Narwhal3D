#!/usr/bin/env python3
"""Surface display grid lines are placed in Rust only; a surface Rust refuses draws no grid.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_surface_display_params.py

`bridge._surface_axis_params` places the lines of a surface's display grid (and of each curved
brep face OCCT does not tessellate) along one direction through
narwhal_pure_core_surface_display_params (native/pure_core/src/surface_display.rs). The Python
twin is retired: its answers on every surface the old parity suite routed and on every face of
the app's own producers are frozen as Rust fixtures
(native/pure_core/tests/surface_records_frozen.rs). This suite checks the host adapter: that
every call reaches Rust, the second call with more room, the named refusals (and that the
display then draws no grid for that face and says why), the required library and the probe.
"""
import base64
import ctypes
import importlib.util
import logging
import math
import os
import random
import sys
import types
from unittest.mock import patch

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


for name in ("nurbs_data", "native_nearest", "bridge"):
    load(name)
native = sys.modules["narwhal3d.native_nearest"]
bridge = sys.modules["narwhal3d.bridge"]
TOL = bridge.CURVE_CHORD_TOL
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def routed(surface, direction):
    before = native._native_surface_display_calls
    got = bridge._surface_axis_params(surface, direction, TOL)
    return got, native._native_surface_display_calls == before + 1


def refusal(fn):
    try:
        fn()
    except native.SurfaceDisplayRefused as exc:
        return str(exc)
    return None


def random_surface(rng):
    rational = rng.random() < 0.5
    ou, ov = rng.randint(2, 5), rng.randint(2, 5)
    nu, nv = rng.randint(ou, ou + 9), rng.randint(ov, ov + 9)
    s = r3.NurbsSurface.Create(3, rational, ou, ov, nu, nv)
    amp = rng.choice([0.0, 0.3, 2.0, 8.0])
    for i in range(nu):
        for j in range(nv):
            w = rng.uniform(0.5, 2.0) if rational else 1.0
            z = amp * math.sin(i * rng.uniform(0.5, 2.0)) * math.cos(j * 0.8)
            s.Points[i, j] = r3.Point4d(i * 1.3 * w, j * 0.9 * w, z * w, w)
    for knots, o, n in ((s.KnotsU, ou, nu), (s.KnotsV, ov, nv)):
        inner = sorted(rng.uniform(0.3, 9.7) for _ in range(n - o))
        for i, k in enumerate([0.0] * (o - 1) + inner + [10.0] * (o - 1)):
            knots[i] = k
    return s


print("\n-- every surface and face is placed by Rust --")
rng = random.Random(20261210)
placed, total = 0, 0
for trial in range(40):
    surface = random_surface(rng)
    target = r3.Brep.CreateFromSurface(surface).Faces[0] if trial % 2 else surface
    for direction in (0, 1):
        got, by_rust = routed(target, direction)
        total += 1
        placed += (by_rust and got is not None and len(got) >= 2
                   and got == sorted(got) and all(map(math.isfinite, got)))
check(placed == total, f"Rust placed every random direction, bare and as a face: {placed}/{total}")

sphere = r3.Sphere(r3.Point3d(1, 0, 0), 3).ToNurbsSurface()
face = r3.Brep.CreateFromSurface(sphere).Faces[0]
profile = r3.PolyCurve()
profile.Append(r3.LineCurve(r3.Point3d(2, 0, 0), r3.Point3d(2, 0, 3)))
profile.Append(r3.LineCurve(r3.Point3d(2, 0, 3), r3.Point3d(1, 0, 4)))
tagged = r3.RevSurface.Create(profile, r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0, 6.0)
tagged.SetUserString("k", "v")
for label, analytic in (
        ("a PlaneSurface", r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 2), r3.Interval(0, 3))),
        ("a cylinder wall (RevSurface face)", r3.Brep.CreateFromCylinder(
            r3.Cylinder(r3.Circle(r3.Point3d(1, 2, 0), 2.5), 4.0), True, True).Faces[0]),
        ("a sphere (RevSurface face)", r3.Brep.CreateFromSphere(
            r3.Sphere(r3.Point3d(0, 1, 2), 3.0)).Faces[0]),
        ("an Extrusion", r3.Extrusion.Create(
            r3.Circle(r3.Point3d(1, 0, 0), 2.0).ToNurbsCurve(), 5.0, True)),
        ("a RevSurface with a PolyCurve profile and a user string", tagged),
        ("a plain Surface holding a NurbsSurface", face.UnderlyingSurface())):
    got = [routed(analytic, d) for d in (0, 1)]
    check(all(g is not None and by_rust for g, by_rust in got), f"{label} is placed by Rust")

# A NurbsSurface shows its knots and puts a line on each; the same surface as a face does not.
# Flat, so the only lines past the ends are the knots.
flat = r3.NurbsSurface.Create(3, False, 3, 2, 6, 2)
for i in range(6):
    for j in range(2):
        flat.Points[i, j] = r3.Point4d(i * 1.0, j * 2.0, 0.0, 1.0)
for i, k in enumerate((0.0, 0.0, 1.0, 2.5, 3.0, 4.0, 4.0)):
    flat.KnotsU[i] = k
flat.KnotsV[0], flat.KnotsV[1] = 0.0, 1.0
bare = bridge._surface_axis_params(flat, 0, TOL)
as_face = bridge._surface_axis_params(r3.Brep.CreateFromSurface(flat).Faces[0], 0, TOL)
check({1.0, 2.5, 3.0} <= set(bare) and as_face == [0.0, 4.0],
      f"a NurbsSurface puts a line on every interior knot ({bare}); its face, which shows no "
      f"knots, does not ({as_face})")

print("\n-- a knot-dense surface needs a second call with more room --")
dense = r3.NurbsSurface.Create(3, False, 4, 2, 1400, 2)
for i in range(1400):
    for j in range(2):
        dense.Points[i, j] = r3.Point4d(i * 0.1, j * 3.0, math.sin(i * 0.07) * 4.0, 1.0)
for k in range(len(dense.KnotsU)):
    dense.KnotsU[k] = min(max(k - 2, 0), 1397) * 0.1 + (k % 7) * 1e-4 * (0 < k - 2 < 1397)
dense.KnotsV[0], dense.KnotsV[1] = 0.0, 1.0
got, by_rust = routed(dense, 0)
check(by_rust and got is not None and len(got) > 1024,
      f"{len(got or [])} parameters (over the first call's 1024) through Rust")

print("\n-- named refusals: no grid, and the reason --")
real_point = r3.BrepFace.PointAt
with patch.object(r3.BrepFace, "PointAt", lambda self, u, v: real_point(self, v, u)):
    why = refusal(lambda: native.surface_display_params(face, 0, TOL))
check(why == native.SURFACE_DISPLAY_TRANSPOSED, "a face read transposed from its surface is refused")
real_closed = r3.BrepFace.IsClosed
with patch.object(r3.BrepFace, "IsClosed", lambda self, d: not real_closed(self, d)):
    why = refusal(lambda: native.surface_display_params(face, 0, TOL))
check(why == native.SURFACE_DISPLAY_TRANSPOSED,
      "a face that closes differently from its surface is refused")
zero_surface = r3.NurbsSurface.Create(3, False, 2, 2, 2, 2)
for i in range(2):
    for j in range(2):
        zero_surface.Points[i, j] = r3.Point4d(i, j, 0.0, 1.0)
for knots in (zero_surface.KnotsU, zero_surface.KnotsV):
    knots[0], knots[1] = 0.0, 1.0
zero_face = r3.Brep.CreateFromSurface(zero_surface).Faces[0]
real_domain = r3.BrepFace.Domain


def signed_zero_domain(self, direction):
    dom = real_domain(self, direction)
    return r3.Interval(-0.0, dom.T1) if direction == 0 else dom


with patch.object(r3.BrepFace, "Domain", signed_zero_domain):
    why = refusal(lambda: native.surface_display_params(zero_face, 0, TOL))
check(why == native.SURFACE_DISPLAY_TRANSPOSED,
      "a face whose domain differs only in signed zero is refused")
# A bare ON_Extrusion whose profile is a 2-D arc is a record Rust does not read (the display
# draws an extrusion through its brep form, whose faces it does read).
host = r3.RevSurface.Create(r3.LineCurve(r3.Point3d(3, 0, 0), r3.Point3d(3, 0, 1)),
                            r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0, 2.0)
arc_extrusion = r3.Extrusion.Create(host.IsoCurve(0, 0.0), 5.0, False)
check(refusal(lambda: native.surface_display_params(arc_extrusion, 0, TOL))
      == native.SURFACE_DISPLAY_UNREAD, "an extrusion of a 2-D arc is refused as unread")
arc_brep = arc_extrusion.ToBrep(True)
check(all(routed(arc_brep.Faces[k], d)[1] for k in range(len(arc_brep.Faces)) for d in (0, 1)),
      "...while every face of its brep form, which the display draws, is placed by Rust")

print("\n-- the display draws no grid for a refused face, and logs why --")
cylinder = r3.Brep.CreateFromCylinder(r3.Cylinder(r3.Circle(r3.Point3d(0, 0, 0), 2.0), 4.0),
                                      True, True)
whole = bridge.brep_to_bmesh(cylinder, 8, 8, trim_planar=True, adaptive=True)
records = []


class Grab(logging.Handler):
    def emit(self, record):
        records.append(record.getMessage())


handler = Grab()
logging.getLogger("narwhal3d.display").addHandler(handler)
real_params = native.surface_display_params


def refuse_curved(surface, direction, tolerance):
    if isinstance(surface, r3.BrepFace) and not surface.IsPlanar():
        raise native.SurfaceDisplayRefused(native.SURFACE_DISPLAY_TRANSPOSED)
    return real_params(surface, direction, tolerance)


with patch.object(native, "surface_display_params", refuse_curved):
    bridge._surface_display_refusal = None
    partial = bridge.brep_to_bmesh(cylinder, 8, 8, trim_planar=True, adaptive=True)
    tris = bridge._brep_face_triangles(cylinder, cylinder.Faces[0])
    lone = bridge.surface_to_bmesh(cylinder.Faces[0])
logging.getLogger("narwhal3d.display").removeHandler(handler)
check(0 < len(partial.faces) < len(whole.faces),
      f"the refused wall draws no grid; its caps still draw ({len(partial.faces)} of "
      f"{len(whole.faces)} faces)")
check(tris == [] and len(lone.faces) == 0 and len(lone.verts) == 0,
      "a refused face gives no hit triangles and no surface mesh, not a guessed grid")
check(bridge.last_surface_display_refusal() == native.SURFACE_DISPLAY_TRANSPOSED
      and native.SURFACE_DISPLAY_TRANSPOSED in records,
      "the refusal is logged and kept by name")

print("\n-- the library is required --")
saved_fn, saved_env = native._surface_display_fn, os.environ["NARWHAL_PURE_CORE"]
libm = next((q for q in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(q)), None)
try:
    native._surface_display_fn = None
    os.environ["NARWHAL_PURE_CORE"] = libm or "/nonexistent/libnarwhal_pure_core.so"
    try:
        bridge._surface_axis_params(sphere, 0, TOL)
        raised = False
    except native.NativeNearestError as exc:
        raised = "required surface display export missing" in str(exc)
    check(raised, "a library without the export raises; there is no fallback route")
finally:
    native._surface_display_fn, os.environ["NARWHAL_PURE_CORE"] = saved_fn, saved_env
check(not hasattr(bridge, "_python_surface_axis_params")
      and not hasattr(native, "SURFACE_DISPLAY_QUALIFIED_PLATFORMS")
      and not hasattr(native, "surface_display_capability"),
      "the Python twin, its platform gate and its parity check are gone")

print("\n-- the probe --")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

library = os.environ["NARWHAL_PURE_CORE"]
try:
    identity = gate.probe_pure_core_surface_display(gate.Path(library))
except ValueError as exc:
    identity = str(exc)
check(identity == gate.PURE_CORE_SURFACE_DISPLAY_IDENTITY,
      "the probe gives the pinned witness parameters, and the refusals their pinned statuses")
if libm:
    try:
        gate.probe_pure_core_surface_display(gate.Path(libm))
        refused = False
    except ValueError:
        refused = True
    check(refused, "libm, which lacks the pure-core exports, is refused by the probe")

print("\n-- adapter allocation and response bounds --")


def malformed_count(record, size, direction, tolerance, visible, out, capacity, count):
    ctypes.cast(count, ctypes.POINTER(ctypes.c_size_t))[0] = capacity + 1
    return 0


check(refusal(lambda: native._surface_display_call(malformed_count, sphere, 0, TOL, True))
      == native.SURFACE_DISPLAY_BAD_RESPONSE,
      "a success count beyond the buffer is refused, not silently truncated")
real_double = ctypes.c_double


class BoundedDouble:
    def __mul__(self, count):
        if count > 1024:
            raise AssertionError("malformed response reached a second allocation")
        return real_double * count


def malformed_room(record, size, direction, tolerance, visible, out, capacity, count):
    ctypes.cast(count, ctypes.POINTER(ctypes.c_size_t))[0] = (3 << 20) + 1025
    return 4


with patch.object(ctypes, "c_double", BoundedDouble()):
    try:
        why = refusal(lambda: native._surface_display_call(malformed_room, sphere, 0, TOL, True))
    except AssertionError:
        why = None
check(why == native.SURFACE_DISPLAY_BAD_RESPONSE,
      "an oversized ROOM count is refused before allocating")


def malformed_value(record, size, direction, tolerance, visible, out, capacity, count):
    ctypes.cast(count, ctypes.POINTER(ctypes.c_size_t))[0] = 2
    out[1] = float("nan")
    return 0


check(refusal(lambda: native._surface_display_call(malformed_value, sphere, 0, TOL, True))
      == native.SURFACE_DISPLAY_BAD_RESPONSE, "nonfinite success parameters are refused")
try:
    native.surface_display_params(sphere, 0, float("nan"))
    bad_tol = False
except ValueError as exc:
    bad_tol = not isinstance(exc, native.SurfaceDisplayRefused)
check(bad_tol, "a non-finite tolerance is a caller error, not a refusal")
fake = types.SimpleNamespace(Encode=lambda: {"data": base64.b64encode(b"\0" * 64).decode()})
check(refusal(lambda: native._surface_display_call(native._surface_display_binding(), fake, 0,
                                                   TOL, False))
      == native.SURFACE_DISPLAY_UNREAD, "a record the export does not recognise is refused as unread")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
