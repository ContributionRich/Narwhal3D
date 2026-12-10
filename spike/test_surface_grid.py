#!/usr/bin/env python3
"""Surface display grids evaluated in Rust: the same points and normals, bit for bit.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_surface_grid.py

`bridge._build_grid` (the display mesh of a surface, and of each curved brep face that OCCT
does not tessellate) asks `native_nearest.surface_grid` for PointAt / NormalAt at every grid
node. Rust (narwhal_pure_core_surface_grid, native/pure_core/src/surface_offset.rs) reads a
NurbsSurface's Encode() record and evaluates with openNURBS's ON_NurbsSurface::Evaluate and
ON_Surface::EvNormal (with its singular-point branch) ported. A BrepFace goes through its
underlying surface only where the face gives the same bits at a few nodes, since openNURBS can
hold a face's surface transposed and rhino3dm does not say so. The route needs a platform in
`native_nearest.SURFACE_GRID_QUALIFIED_PLATFORMS` AND the loaded rhino3dm passing the parity
check on the surface offset witnesses. Malformed calls go to the export in a child process.
"""
import base64
import importlib.util
import json
import math
import os
import platform
import random
import subprocess
import sys
import time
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


qualified = (sys.platform, platform.machine()) in native.SURFACE_GRID_QUALIFIED_PLATFORMS


def routed(surface, us, vs):
    before = native._native_surface_grid_calls
    got = native.surface_grid(surface, us, vs)
    return got, native._native_surface_grid_calls == before + 1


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


print("\n-- the route is live where qualified --")
start = time.perf_counter()
capability = native.surface_grid_capability()
cost = time.perf_counter() - start
if qualified:
    check(capability == "qualified",
          f"{sys.platform}/{platform.machine()} qualifies (one-time parity check {cost * 1e3:.0f} ms)")
else:
    check(capability.startswith("not qualified"), f"{capability!r} on an unqualified platform")

print("\n-- random surfaces and brep faces: Rust's grid is PointAt / NormalAt's, bit for bit --")
rng = random.Random(20261127)
KINDS = ("sphere", "cylinder", "bump", "rational")
mismatches, decided = [], {"surface": 0, "face": 0}
rust_s = python_s = 0.0
for trial in range(60):
    surface = random_surface(rng, KINDS[trial % 4])
    target = r3.Brep.CreateFromSurface(surface).Faces[0] if trial % 2 else surface
    us, vs = grid_params(target, rng.randint(8, 48), rng.randint(8, 48))
    t = time.perf_counter()
    got, by_rust = routed(target, us, vs)
    rust_s += time.perf_counter() - t
    t = time.perf_counter()
    want = native._point_normal_grid(target, us, vs)
    python_s += time.perf_counter() - t
    if got is not None and got != want:
        mismatches.append(trial)
    decided["face" if trial % 2 else "surface"] += by_rust
check(not mismatches, f"60 grids (spheres with their poles, cylinders, rational and "
      f"non-rational bumps; bare and as brep faces) give PointAt's bits (mismatches: {mismatches})")
check(not qualified or decided == {"surface": 30, "face": 30},
      f"Rust evaluated every one: {decided}")
print(f"  Rust route {rust_s * 1e3:.0f} ms, PointAt/NormalAt {python_s * 1e3:.0f} ms in total")

print("\n-- a face that does not evaluate as its surface keeps PointAt --")
sphere = r3.Sphere(r3.Point3d(1, 0, 0), 3).ToNurbsSurface()
face = r3.Brep.CreateFromSurface(sphere).Faces[0]
us, vs = grid_params(face, 12, 9)
real_point, real_normal = r3.BrepFace.PointAt, r3.BrepFace.NormalAt
with patch.object(r3.BrepFace, "PointAt", lambda self, u, v: real_point(self, v, u)), \
        patch.object(r3.BrepFace, "NormalAt", lambda self, u, v: real_normal(self, v, u)):
    got, by_rust = routed(face, us, vs)
check(got is None and not by_rust, "a face read transposed from its surface is left to PointAt")
plane = r3.PlaneSurface(r3.Plane.WorldXY(), r3.Interval(0, 2), r3.Interval(0, 3))
got, by_rust = routed(plane, *grid_params(plane, 4, 4))
check(got is None and not by_rust, "a PlaneSurface (not a NURBS record) is left to PointAt")

print("\n-- bridge._build_grid: the display mesh is unchanged --")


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
    ids = {id(v): k for k, v in enumerate(bm.verts.made)}
    return ([(v.co, tuple(v.normal)) for v in bm.verts.made],
            [tuple(ids[i] for i in f) for f in bm.faces.made])


for label, surface in (("sphere", sphere), ("sphere face", face),
                       ("bump", random_surface(rng, "bump"))):
    us, vs = bridge._surface_axis_params(surface, 0, bridge.CURVE_CHORD_TOL), \
        bridge._surface_axis_params(surface, 1, bridge.CURVE_CHORD_TOL)
    before = native._native_surface_grid_calls
    fast = mesh(surface, us, vs)
    used = native._native_surface_grid_calls == before + 1
    with patch.object(native, "surface_grid", lambda *args: None):
        slow = mesh(surface, us, vs)
    check(fast == slow and (used or not qualified),
          f"{label}: {len(fast[0])} vertices and {len(fast[1])} quads, the same as through PointAt")

print("\n-- qualification: the probe, the platform set, and the parity check --")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

library = os.environ["NARWHAL_PURE_CORE"]
try:
    identity = gate.probe_pure_core_surface_grid(gate.Path(library))
except ValueError as exc:
    identity = str(exc)
check(identity == gate.PURE_CORE_SURFACE_GRID_IDENTITY,
      "the probe gives the pinned witness grids, and the refusals their pinned statuses")
libm = next((q for q in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(q)), None)
if libm:
    try:
        gate.probe_pure_core_surface_grid(gate.Path(libm))
        refused = False
    except ValueError:
        refused = True
    check(refused, "libm, which lacks the pure-core exports, is refused by the probe")
check(native.SURFACE_GRID_QUALIFIED_PLATFORMS == gate.PURE_CORE_SURFACE_GRID_QUALIFIED_PLATFORMS,
      "the runtime platform set equals the qualification record in check_pure_core")
us, vs = grid_params(sphere, 12, 9)
real_platform, real_machine = sys.platform, platform.machine
try:
    for plat, machine in (("win32", "AMD64"), ("linux", "aarch64"), ("darwin", "arm64")):
        sys.platform, platform.machine = plat, (lambda m=machine: m)
        native._surface_grid_state = None
        check(native.surface_grid_capability().startswith(f"not qualified on {plat}/{machine}")
              and native.surface_grid(sphere, us, vs) is None,
              f"{plat}/{machine} keeps PointAt")
finally:
    sys.platform, platform.machine = real_platform, real_machine
    native._surface_grid_state = None
real_grid = native._point_normal_grid


def nudged(surface, us, vs):
    points, normals = real_grid(surface, us, vs)
    x, y, z = points[1][1]
    points[1][1] = (math.nextafter(x, math.inf), y, z)
    return points, normals


native._point_normal_grid = nudged
try:
    native._surface_grid_state = None
    check("differs" in native.surface_grid_capability()
          and native.surface_grid(sphere, us, vs) is None,
          "an SDK whose PointAt rounds differently on the witnesses keeps PointAt")
finally:
    native._point_normal_grid = real_grid
    native._surface_grid_state = None
check(native.surface_grid_capability() == "qualified" or not qualified,
      "the parity check passes again with the real SDK")

# Actual SDK qualification must distinguish signed zero, not just float equality.
def signed_zero_grid(surface, us, vs):
    grid = real_grid(surface, us, vs)
    for matrix in grid:
        for row in matrix:
            for i, point in enumerate(row):
                for k, value in enumerate(point):
                    if value == 0.0:
                        changed = list(point)
                        changed[k] = math.copysign(0.0, -math.copysign(1.0, value))
                        row[i] = tuple(changed)
                        return grid
    raise AssertionError("signed-zero witness has no zero coordinate")


native._point_normal_grid = signed_zero_grid
try:
    native._surface_grid_state = None
    check(not qualified or "differs" in native.surface_grid_capability(),
          "an SDK differing only in signed zero keeps PointAt")
finally:
    native._point_normal_grid = real_grid
    native._surface_grid_state = None

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
