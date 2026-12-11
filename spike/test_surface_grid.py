#!/usr/bin/env python3
"""Surface display grids are evaluated in Rust only; a surface Rust refuses draws no grid.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_surface_grid.py

`bridge._build_grid` (the display mesh of a surface, and of each curved brep face that OCCT
does not tessellate) asks `native_nearest.surface_grid` for PointAt / NormalAt at every grid
node. Rust (narwhal_pure_core_surface_grid, native/pure_core/src/surface_offset.rs and
surface_record.rs) reads a NurbsSurface's, PlaneSurface's, RevSurface's or Extrusion's Encode()
record and evaluates with openNURBS's Evaluate and ON_Surface::EvNormal (with its
singular-point branch) ported. The Python twin is retired: its answers are frozen as Rust
fixtures (native/pure_core/tests/surface_records_frozen.rs). This suite checks the host
adapter: that every call reaches Rust with rhino3dm's bits, the named refusals (and that the
display then draws no grid for that surface and says why), the required library and the probe.
"""
import importlib.util
import logging
import math
import os
import random
import struct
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


def bits(grid):
    flat = [x for matrix in grid for row in matrix for p in row for x in p]
    return struct.pack(f"<{len(flat)}d", *flat)


def sdk_grid(surface, us, vs):
    """rhino3dm's own PointAt / NormalAt: the reference this suite compares with."""
    points = [[(p.X, p.Y, p.Z) for p in (surface.PointAt(u, v) for v in vs)] for u in us]
    normals = [[(n.X, n.Y, n.Z) for n in (surface.NormalAt(u, v) for v in vs)] for u in us]
    return points, normals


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


print("\n-- every surface and face is evaluated by Rust, with rhino3dm's bits --")
rng = random.Random(20261127)
KINDS = ("sphere", "cylinder", "bump", "rational")
wrong, routed_all = [], True
for trial in range(24):
    surface = random_surface(rng, KINDS[trial % 4])
    target = r3.Brep.CreateFromSurface(surface).Faces[0] if trial % 2 else surface
    us, vs = grid_params(target, rng.randint(8, 24), rng.randint(8, 24))
    got, by_rust = routed(target, us, vs)
    routed_all &= by_rust
    if bits(got) != bits(sdk_grid(target, us, vs)):
        wrong.append(trial)
check(routed_all and not wrong, f"24 NURBS grids (spheres with their poles, cylinders, bumps; "
      f"bare and as brep faces) through Rust, equal bit for bit (differ: {wrong})")

profile = r3.PolyCurve()
profile.Append(r3.LineCurve(r3.Point3d(0, 0, -1), r3.Point3d(2, 0, 0)))
profile.Append(r3.LineCurve(r3.Point3d(2, 0, 0), r3.Point3d(2, 0, 3)))
profile.Append(r3.LineCurve(r3.Point3d(2, 0, 3), r3.Point3d(0, 0, 4)))
tagged = r3.RevSurface.Create(profile, r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0, 6.0)
tagged.SetUserString("k", "v")
cone = r3.RevSurface.Create(r3.LineCurve(r3.Point3d(0, 0, 3), r3.Point3d(2, 0, 0)),
                            r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0, 2 * math.pi)
sphere_face = r3.Brep.CreateFromSphere(r3.Sphere(r3.Point3d(0, 1, 2), 3.0)).Faces[0]
for label, analytic in (
        ("a PlaneSurface", r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 2), r3.Interval(0, 3))),
        ("a cylinder wall (RevSurface face)", r3.Brep.CreateFromCylinder(
            r3.Cylinder(r3.Circle(r3.Point3d(1, 2, 0), 2.5), 4.0), True, True).Faces[0]),
        ("a sphere with its poles (RevSurface face)", sphere_face),
        ("a cone with its apex (RevSurface)", cone),
        ("an Extrusion", r3.Extrusion.Create(
            r3.Circle(r3.Point3d(1, 0, 0), 2.0).ToNurbsCurve(), 5.0, True)),
        ("a RevSurface with a PolyCurve profile through the axis and a user string", tagged)):
    us, vs = grid_params(analytic, 9, 7)
    got, by_rust = routed(analytic, us, vs)
    check(by_rust and bits(got) == bits(sdk_grid(analytic, us, vs)),
          f"{label}: Rust gives PointAt / NormalAt's bits")

print("\n-- bridge._build_grid: the display mesh --")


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


for label, surface in (("sphere face", sphere_face), ("cone", cone)):
    us = bridge._surface_axis_params(surface, 0, bridge.CURVE_CHORD_TOL)
    vs = bridge._surface_axis_params(surface, 1, bridge.CURVE_CHORD_TOL)
    bm = mesh(surface, us, vs)
    points, normals = sdk_grid(surface, us, vs)
    seen = {(v.co, tuple(v.normal)) for v in bm.verts.made}
    want = {(points[i][j], normals[i][j]) for i in range(len(us)) for j in range(len(vs))}
    check(bm.faces.made and bm.verts.made and seen <= want,
          f"{label}: {len(bm.verts.made)} vertices and {len(bm.faces.made)} quads at PointAt / "
          f"NormalAt's bits")

print("\n-- named refusals: no grid, and the reason --")
face = r3.Brep.CreateFromSurface(r3.Sphere(r3.Point3d(1, 0, 0), 3).ToNurbsSurface()).Faces[0]
us, vs = grid_params(face, 12, 9)
real_point = r3.BrepFace.PointAt
with patch.object(r3.BrepFace, "PointAt", lambda self, u, v: real_point(self, v, u)):
    why = refusal(lambda: native.surface_grid(face, us, vs))
check(why == native.SURFACE_DISPLAY_TRANSPOSED, "a face read transposed from its surface is refused")
host = r3.RevSurface.Create(r3.LineCurve(r3.Point3d(3, 0, 0), r3.Point3d(3, 0, 1)),
                            r3.Line(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 1)), 0, 2.0)
arc_extrusion = r3.Extrusion.Create(host.IsoCurve(0, 0.0), 5.0, False)
check(refusal(lambda: native.surface_grid(arc_extrusion, *grid_params(arc_extrusion, 4, 4)))
      == native.SURFACE_GRID_UNREAD, "an extrusion of a 2-D arc (a record Rust does not read) "
      "is refused as unread")
arc_brep = arc_extrusion.ToBrep(True)
check(all(routed(f, *grid_params(f, 4, 4))[1] for f in arc_brep.Faces),
      "...while every face of its brep form, which the display draws, is evaluated by Rust")
check(refusal(lambda: native.surface_grid(cone, [0.0] * 1025, [0.0] * 1025))
      == native.SURFACE_GRID_TOO_LARGE, "a grid past the export's node bound is refused")
try:
    native.surface_grid(cone, [0.0, float("nan")], [0.0])
    bad = False
except ValueError as exc:
    bad = not isinstance(exc, native.SurfaceGridRefused)
check(bad, "a non-finite parameter is a caller error, not a refusal")

records = []


class Grab(logging.Handler):
    def emit(self, record):
        records.append(record.getMessage())


handler = Grab()
logging.getLogger("narwhal3d.display").addHandler(handler)
cylinder = r3.Brep.CreateFromCylinder(r3.Cylinder(r3.Circle(r3.Point3d(0, 0, 0), 2.0), 4.0),
                                      True, True)
whole = bridge.brep_to_bmesh(cylinder, 8, 8, trim_planar=True, adaptive=True)
real_grid = native.surface_grid


def refuse_curved(surface, us, vs):
    if isinstance(surface, r3.BrepFace) and not surface.IsPlanar():
        raise native.SurfaceGridRefused(native.SURFACE_GRID_UNREAD)
    return real_grid(surface, us, vs)


with patch.object(native, "surface_grid", refuse_curved):
    bridge._surface_display_refusal = None
    partial = bridge.brep_to_bmesh(cylinder, 8, 8, trim_planar=True, adaptive=True)
    lone = bridge.surface_to_bmesh(cylinder.Faces[0])
logging.getLogger("narwhal3d.display").removeHandler(handler)
check(len(partial.faces) < len(whole.faces),
      f"the refused wall draws no grid ({len(partial.faces)} of {len(whole.faces)} faces)")
check(len(lone.faces) == 0 and len(lone.verts) == 0,
      "a refused surface gives no surface mesh, not a guessed grid")
check(bridge.last_surface_display_refusal() == native.SURFACE_GRID_UNREAD
      and native.SURFACE_GRID_UNREAD in records, "the refusal is logged and kept by name")

print("\n-- the library is required --")
saved_fn, saved_env = native._surface_grid_fn, os.environ["NARWHAL_PURE_CORE"]
libm = next((q for q in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(q)), None)
try:
    native._surface_grid_fn = None
    os.environ["NARWHAL_PURE_CORE"] = libm or "/nonexistent/libnarwhal_pure_core.so"
    try:
        native.surface_grid(cone, [0.0], [0.0])
        raised = False
    except native.NativeNearestError as exc:
        raised = "required surface grid export missing" in str(exc)
    check(raised, "a library without the export raises; there is no fallback route")
finally:
    native._surface_grid_fn, os.environ["NARWHAL_PURE_CORE"] = saved_fn, saved_env
check(not any(hasattr(native, n) for n in (
    "_point_normal_grid", "_grid_bits", "_surface_grid_parity", "surface_grid_capability",
    "SURFACE_GRID_QUALIFIED_PLATFORMS")),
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
