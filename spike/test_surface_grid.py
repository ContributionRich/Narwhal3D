#!/usr/bin/env python3
"""Surface display grids are evaluated in Rust only; a surface Rust refuses draws no grid.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_surface_grid.py

`bridge._build_grid` (the display mesh of a surface, and of each curved brep face that OCCT
does not tessellate) evaluates PointAt / NormalAt at every grid node through
narwhal_pure_core_surface_grid (native/pure_core/src/surface_offset.rs, with analytic records
from native/pure_core/src/surface_record.rs). The Python twin is retired: its answers on
rhino3dm 8.35.0 are frozen as Rust fixtures (native/pure_core/tests/surface_display_host_cases.rs).
This suite checks the host adapter: that every NURBS and analytic surface reaches Rust, that
`bridge._build_grid` produces valid meshes through Rust, the named refusals (and that the
display then draws no grid and says why), the required library and the probe.
"""
import base64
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
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def routed(surface, us, vs):
    before = native._native_surface_grid_calls
    got = native.surface_grid(surface, us, vs)
    return got, native._native_surface_grid_calls == before + 1


def refusal(fn):
    try:
        fn()
    except native.SurfaceGridRefused as exc:
        return str(exc)
    return None


def grid_params(surface, nu, nv):
    du, dv = surface.Domain(0), surface.Domain(1)
    return ([du.T0 + (du.T1 - du.T0) * i / nu for i in range(nu + 1)],
            [dv.T0 + (dv.T1 - dv.T0) * j / nv for j in range(nv + 1)])


def random_surface(rng, kind):
    if kind == "sphere":
        return r3.Sphere(r3.Point3d(rng.uniform(-5, 5), 0, 0), rng.uniform(1, 8)).ToNurbsSurface()
    if kind == "cylinder":
        return r3.Cylinder(r3.Circle(rng.uniform(1, 5)), rng.uniform(2, 9)).ToNurbsSurface()
    rational = kind == "rational"
    s = r3.NurbsSurface.Create(3, rational, 4, 3, 7, 6)
    for i in range(7):
        for j in range(6):
            w = rng.uniform(0.7, 1.3) if rational else 1.0
            s.Points[i, j] = r3.Point4d(i * 2.0 * w, j * 2.0 * w, rng.uniform(-1, 1) * w, w)
    for knots, o, c in ((s.KnotsU, 4, 7), (s.KnotsV, 3, 6)):
        a, b = rng.uniform(-9, 0), rng.uniform(1, 9)
        inner = sorted(rng.uniform(0, 1) for _ in range(c - o))
        for i, k in enumerate([0.0] * (o - 1) + inner + [1.0] * (o - 1)):
            knots[i] = a + (b - a) * k
    return s


print("\n-- every NURBS and analytic surface and face is evaluated by Rust --")
rng = random.Random(20261127)
KINDS = ("sphere", "cylinder", "bump", "rational")
decided = {"surface": 0, "face": 0}
for trial in range(40):
    surface = random_surface(rng, KINDS[trial % 4])
    target = r3.Brep.CreateFromSurface(surface).Faces[0] if trial % 2 else surface
    us, vs = grid_params(target, rng.randint(6, 24), rng.randint(6, 24))
    (pts, nrm), by_rust = routed(target, us, vs)
    ok_grid = (by_rust and len(pts) == len(us) and len(pts[0]) == len(vs)
               and len(nrm) == len(us) and len(nrm[0]) == len(vs)
               and all(math.isfinite(c) for row in pts for p in row for c in p)
               and all(math.isfinite(c) for row in nrm for n in row for c in n))
    decided["face" if trial % 2 else "surface"] += ok_grid
check(decided == {"surface": 20, "face": 20},
      f"Rust evaluated every random NURBS grid, bare and as a face: {decided}")

sphere = r3.Sphere(r3.Point3d(1, 0, 0), 3).ToNurbsSurface()
face = r3.Brep.CreateFromSurface(sphere).Faces[0]
profile = r3.PolyCurve()
profile.Append(r3.LineCurve(r3.Point3d(2, 0, 0), r3.Point3d(2, 0, 3)))
profile.Append(r3.LineCurve(r3.Point3d(2, 0, 3), r3.Point3d(1, 0, 4)))
tagged = r3.RevSurface.Create(profile, r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0, 6.0)
tagged.SetUserString("k", "v")
cone = r3.RevSurface.Create(
    r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(3, 0, 4)),
    r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0.0, 2.0 * math.pi)
for label, analytic in (
        ("a PlaneSurface", r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 2), r3.Interval(0, 3))),
        ("a cylinder wall (RevSurface face)", r3.Brep.CreateFromCylinder(
            r3.Cylinder(r3.Circle(r3.Point3d(1, 2, 0), 2.5), 4.0), True, True).Faces[0]),
        ("a sphere (RevSurface face, incl. poles)", r3.Brep.CreateFromSphere(
            r3.Sphere(r3.Point3d(0, 1, 2), 3.0)).Faces[0]),
        ("a cone (RevSurface with apex)", cone),
        ("an Extrusion", r3.Extrusion.Create(
            r3.Circle(r3.Point3d(1, 0, 0), 2.0).ToNurbsCurve(), 5.0, True)),
        ("a RevSurface with a PolyCurve profile and a user string", tagged),
        ("a plain Surface holding a NurbsSurface", face.UnderlyingSurface())):
    us, vs = grid_params(analytic, 6, 4)
    (pts, nrm), by_rust = routed(analytic, us, vs)
    ok_grid = (by_rust and len(pts) == 7 and len(pts[0]) == 5
               and all(abs(math.hypot(*n) - 1.0) < 1e-12 for row in nrm for n in row))
    check(ok_grid, f"{label} is evaluated by Rust with unit normals")

print("\n-- bridge._build_grid builds meshes through Rust only --")


class Verts:
    def __init__(self):
        self.made = []

    def new(self, co):
        vert = types.SimpleNamespace(co=tuple(co), normal=None)
        self.made.append(vert)
        return vert


class Faces:
    def __init__(self):
        self.made = []

    def new(self, verts):
        self.made.append(tuple(id(v) for v in verts))


def mesh(surface, us, vs):
    bm = types.SimpleNamespace(verts=Verts(), faces=Faces())
    bridge._build_grid(bm, surface, us, vs)
    return bm


for label, surface in (
        ("sphere", sphere),
        ("sphere face", face),
        ("plane", r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 2), r3.Interval(0, 3))),
        ("rev cone", cone),
        ("bump", random_surface(rng, "bump"))):
    us = bridge._surface_axis_params(surface, 0, bridge.CURVE_CHORD_TOL)
    vs = bridge._surface_axis_params(surface, 1, bridge.CURVE_CHORD_TOL)
    before = native._native_surface_grid_calls
    bm = mesh(surface, us, vs)
    used = native._native_surface_grid_calls == before + 1
    check(used and len(bm.verts.made) > 0 and len(bm.faces.made) > 0,
          f"{label}: {len(bm.verts.made)} vertices and {len(bm.faces.made)} quads via Rust")

print("\n-- named refusals: no grid, and the reason --")
us, vs = grid_params(face, 12, 9)
real_point = r3.BrepFace.PointAt
with patch.object(r3.BrepFace, "PointAt", lambda self, u, v: real_point(self, v, u)):
    why = refusal(lambda: native.surface_grid(face, us, vs))
check(why == native.SURFACE_GRID_TRANSPOSED,
      "a face read transposed from its surface is refused")
real_closed = r3.BrepFace.IsClosed
with patch.object(r3.BrepFace, "IsClosed", lambda self, d: not real_closed(self, d)):
    why = refusal(lambda: native.surface_grid(face, us, vs))
check(why == native.SURFACE_GRID_TRANSPOSED,
      "a face that closes differently from its surface is refused")
host = r3.RevSurface.Create(r3.LineCurve(r3.Point3d(3, 0, 0), r3.Point3d(3, 0, 1)),
                            r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0, 2.0)
arc_extrusion = r3.Extrusion.Create(host.IsoCurve(0, 0.0), 5.0, False)
check(refusal(lambda: native.surface_grid(arc_extrusion, *grid_params(arc_extrusion, 4, 4)))
      == native.SURFACE_GRID_UNREAD, "an extrusion of a 2-D arc is refused as unread")
arc_brep = arc_extrusion.ToBrep(True)
check(all(routed(arc_brep.Faces[k], *grid_params(arc_brep.Faces[k], 4, 4))[1]
          for k in range(len(arc_brep.Faces))),
      "...while every face of its brep form, which the display draws, is evaluated by Rust")
check(refusal(lambda: native.surface_grid(sphere, [0.0] * 1025, [0.0] * 1025))
      == native.SURFACE_GRID_TOO_LARGE, "a grid past the node limit is refused by name")
fake = types.SimpleNamespace(Encode=lambda: {"data": base64.b64encode(b"\0" * 64).decode()})
check(refusal(lambda: native._surface_grid_call(native._surface_grid_binding(), fake,
                                                [0.0, 1.0], [0.0, 1.0]))
      == native.SURFACE_GRID_UNREAD, "a record the export does not recognise is refused as unread")
try:
    native.surface_grid(sphere, [0.0, float("nan")], [0.0, 1.0])
    bad_param = False
except ValueError as exc:
    bad_param = not isinstance(exc, native.SurfaceGridRefused)
check(bad_param, "a non-finite parameter is a caller error, not a refusal")

records = []


class Grab(logging.Handler):
    def emit(self, record):
        records.append(record.getMessage())


handler = Grab()
logging.getLogger("narwhal3d.display").addHandler(handler)
bridge._surface_display_refusal = None
with patch.object(r3.BrepFace, "PointAt", lambda self, u, v: real_point(self, v, u)):
    bm = mesh(face, us, vs)
logging.getLogger("narwhal3d.display").removeHandler(handler)
check(len(bm.verts.made) == 0 and len(bm.faces.made) == 0
      and bridge.last_surface_display_refusal() == native.SURFACE_GRID_TRANSPOSED
      and native.SURFACE_GRID_TRANSPOSED in records,
      "bridge._build_grid draws no grid for a refused face and logs why")

print("\n-- the library is required and the Python twin is gone --")
saved_fn, saved_env = native._surface_grid_fn, os.environ["NARWHAL_PURE_CORE"]
libm = next((q for q in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(q)), None)
try:
    native._surface_grid_fn = None
    os.environ["NARWHAL_PURE_CORE"] = libm or "/nonexistent/libnarwhal_pure_core.so"
    try:
        native.surface_grid(sphere, [0.0, 1.0], [0.0, 1.0])
        raised = False
    except native.NativeNearestError as exc:
        raised = "required surface grid export missing" in str(exc)
    check(raised, "a library without the export raises; there is no fallback route")
finally:
    native._surface_grid_fn, os.environ["NARWHAL_PURE_CORE"] = saved_fn, saved_env
check(not hasattr(native, "_point_normal_grid")
      and not hasattr(native, "_grid_bits")
      and not hasattr(native, "_surface_grid_parity")
      and not hasattr(native, "SURFACE_GRID_QUALIFIED_PLATFORMS")
      and not hasattr(native, "surface_grid_capability")
      and not hasattr(native, "_surface_offset_witnesses"),
      "the Python twin, its platform gate and its parity check are gone")

print("\n-- the probe --")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

library = os.environ["NARWHAL_PURE_CORE"]
try:
    identity = gate.probe_pure_core_surface_grid(gate.Path(library))
except ValueError as exc:
    identity = str(exc)
check(identity == gate.PURE_CORE_SURFACE_GRID_IDENTITY,
      "the probe gives the pinned witness grids, and the refusals their pinned statuses")
if libm:
    try:
        gate.probe_pure_core_surface_grid(gate.Path(libm))
        refused = False
    except ValueError:
        refused = True
    check(refused, "libm, which lacks the pure-core exports, is refused by the probe")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
