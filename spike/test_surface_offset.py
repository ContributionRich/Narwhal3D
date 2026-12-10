#!/usr/bin/env python3
"""Surface offsets (OffsetSrf) refined in Rust: the same surface, bit for bit, on the platforms measured.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_surface_offset.py

`offset.surface_offset` hands a `NurbsSurface`'s `Encode()` record to Rust
(native/pure_core/src/surface_offset.rs, through `native_nearest.surface_offset_fit`). Rust runs
the Python route's refinement loop (knot insertion, the control net moved along the normal at
the Greville abscissae, the 25 x 25 check against the TRUE offset, the fold test) with
openNURBS's ON_NurbsSurface::Evaluate, ON_Surface::EvNormal (with its singular-point branch)
and ON_NurbsSurface::InsertKnot (eb92af3) ported. Parity is checked on the packed bytes of
every control point, knot and deviation against `offset._python_surface_offset`, and on its
folds and approximations. The route needs a platform in
`native_nearest.SURFACE_OFFSET_QUALIFIED_PLATFORMS` (Linux x86-64, where this suite measures
it) AND the loaded rhino3dm passing the parity check on the witness surfaces. Malformed calls
go to the export in a child process, so an abort fails a check.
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


for name in ("nurbs_data", "native_nearest", "offset"):
    load(name)
native = sys.modules["narwhal3d.native_nearest"]
off = sys.modules["narwhal3d.offset"]
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def bits(result):
    if result.curve is None:
        return ("refused", result.warning)
    return native._surface_bits(result.curve, result.max_deviation), result.warning


def python_route(surface, distance, tolerance, max_refine=6):
    real = native.surface_offset_fit
    native.surface_offset_fit = lambda *args: None
    try:
        return off.surface_offset(surface, distance, tolerance, max_refine)
    finally:
        native.surface_offset_fit = real


def routed(surface, distance, tolerance, max_refine=6):
    """(Rust-routed result, whether Rust decided it)."""
    before = native._native_surface_offset_calls
    result = off.surface_offset(surface, distance, tolerance, max_refine)
    return result, native._native_surface_offset_calls == before + 1


qualified = (sys.platform, platform.machine()) in native.SURFACE_OFFSET_QUALIFIED_PLATFORMS

print("\n-- the route is live where qualified --")
start = time.perf_counter()
capability = native.surface_offset_capability(off._python_surface_offset)
cost = time.perf_counter() - start
if qualified:
    check(capability == "qualified",
          f"{sys.platform}/{platform.machine()} qualifies (one-time parity check {cost * 1e3:.0f} ms)")
else:
    check(capability.startswith("not qualified"), f"{capability!r} on an unqualified platform")


def bumpy(rng, rational):
    nu, nv = rng.randint(4, 7), rng.randint(4, 7)
    ou, ov = rng.choice((2, 3, 4)), rng.choice((3, 4))
    s = r3.NurbsSurface.Create(3, rational, ou, ov, nu, nv)
    for i in range(nu):
        for j in range(nv):
            w = rng.uniform(0.7, 1.4) if rational else 1.0
            x, y = i * rng.uniform(1.5, 2.5), j * rng.uniform(1.5, 2.5)
            z = math.sin(i * rng.uniform(0.5, 1.2)) * math.cos(j * 0.8) * rng.uniform(0.2, 0.8)
            s.Points[i, j] = r3.Point4d(x * w, y * w, z * w, w)
    for knots, o, c in ((s.KnotsU, ou, nu), (s.KnotsV, ov, nv)):
        inner = sorted(rng.uniform(0, 10) for _ in range(c - o))
        a, b = rng.uniform(-20, 0), rng.uniform(1, 30)
        for i, k in enumerate([0.0] * (o - 1) + inner + [10.0] * (o - 1)):
            knots[i] = a + (b - a) * k / 10.0
    return s


print("\n-- random surfaces: Rust's surface, fold or approximation is the Python route's, bit for bit --")
rng = random.Random(20261126)
KINDS = ("bumpy", "rational", "sphere", "cylinder")
mismatches, outcomes, left = [], {}, 0
rust_s = python_s = 0.0
for trial in range(60):
    kind = KINDS[trial % len(KINDS)]
    if kind == "sphere":
        surface = r3.Sphere(r3.Point3d(rng.uniform(-5, 5), 0, 0), rng.uniform(2, 8)).ToNurbsSurface()
    elif kind == "cylinder":
        surface = r3.Cylinder(r3.Circle(rng.uniform(1, 5)), rng.uniform(2, 9)).ToNurbsSurface()
    else:
        surface = bumpy(rng, kind == "rational")
    distance = rng.choice((1, -1)) * rng.uniform(0.1, 1.5) * (3 if rng.random() < 0.15 else 1)
    tolerance = rng.choice((1e-1, 3e-2, 1e-2, 3e-3))
    max_refine = rng.choice((6, 6, 2, 1))
    t = time.perf_counter()
    got, by_rust = routed(surface, distance, tolerance, max_refine)
    rust_s += time.perf_counter() - t
    t = time.perf_counter()
    want = python_route(surface, distance, tolerance, max_refine)
    python_s += time.perf_counter() - t
    if bits(got) != bits(want):
        mismatches.append((trial, kind))
    left += not by_rust
    outcome = ("folded" if want.curve is None else "approximate" if want.warning else "within")
    outcomes[outcome] = outcomes.get(outcome, 0) + 1
check(not mismatches, f"60 random surfaces give the Python route's bits (mismatches: {mismatches})")
check(not qualified or (left == 0 and all(outcomes.get(k, 0) >= 5
                                          for k in ("within", "approximate", "folded"))),
      f"Rust decided every one ({left} went to Python): {outcomes}")
print(f"  Rust route {rust_s * 1e3:.0f} ms, Python route {python_s * 1e3:.0f} ms in total")

print("\n-- fixtures --")
big = r3.NurbsSurface.Create(3, False, 4, 4, 10, 10)
for i in range(10):
    for j in range(10):
        big.Points[i, j] = r3.Point4d(i * 2.0, j * 2.0, math.sin(i) * math.cos(j) * 1.5, 1.0)
for knots in (big.KnotsU, big.KnotsV):
    for i in range(12):
        knots[i] = float(min(max(i - 2, 0), 7))
got, by_rust = routed(big, 0.5, 1e-3)
check((by_rust or not qualified) and got.curve.Points.CountU * got.curve.Points.CountV * 24 > (1 << 19)
      and bits(got) == bits(python_route(big, 0.5, 1e-3)),
      f"a surface larger than the first buffers ({got.curve.Points.CountU} x "
      f"{got.curve.Points.CountV} controls) is fetched again at its size")
got, by_rust = routed(big, -6.0, 1e-2)
check((by_rust or not qualified) and got.curve is None and "inverts" in got.warning
      and bits(got) == bits(python_route(big, -6.0, 1e-2)),
      "an offset past the radius of curvature is refused, with the Python route's warning")
plane = r3.NurbsSurface.Create(3, False, 2, 2, 2, 2)
for i, (x, y) in enumerate(((0, 0), (0, 3), (4, 0), (4, 3))):
    plane.Points[i // 2, i % 2] = r3.Point4d(x, y, 1.0, 1.0)
for knots in (plane.KnotsU, plane.KnotsV):
    knots[0], knots[1] = 0.0, 1.0
got, by_rust = routed(plane, 0.25, 1e-3)
check((by_rust or not qualified) and got.exact and got.max_deviation < 1e-12
      and bits(got) == bits(python_route(plane, 0.25, 1e-3)),
      "a plane offsets exactly, and is still reported exact")

print("\n-- qualification: the probe, the platform set, and the parity check --")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

library = os.environ["NARWHAL_PURE_CORE"]
try:
    identity = gate.probe_pure_core_surface_offset(gate.Path(library))
except ValueError as exc:
    identity = str(exc)
check(identity == gate.PURE_CORE_SURFACE_OFFSET_IDENTITY,
      "the probe gives the pinned witness surfaces, and the refusals their pinned statuses")
try:
    gate.probe_pure_core_surface_offset(gate.Path(ROOT) / "no-such-library.so")
    refused = False
except ValueError:
    refused = True
check(refused, "a missing library is refused by the probe")
libm = next((q for q in ("/lib64/libm.so.6", "/usr/lib64/libm.so.6",
                         "/usr/lib/x86_64-linux-gnu/libm.so.6") if os.path.isfile(q)), None)
if sys.platform == "linux" and libm:
    try:
        gate.probe_pure_core_surface_offset(gate.Path(libm))
        refused = False
    except ValueError:
        refused = True
    check(refused, "libm, which lacks the pure-core exports, is refused by the probe")
check(native.SURFACE_OFFSET_QUALIFIED_PLATFORMS
      == gate.PURE_CORE_SURFACE_OFFSET_QUALIFIED_PLATFORMS,
      "the runtime platform set equals the qualification record in check_pure_core")
bump = r3.NurbsSurface.Create(3, False, 4, 4, 6, 6)
for i in range(6):
    for j in range(6):
        bump.Points[i, j] = r3.Point4d(i, j, 1.0 if 2 <= i < 4 and 2 <= j < 4 else 0.0, 1.0)
for knots in (bump.KnotsU, bump.KnotsV):
    for i, k in enumerate((0, 0, 0, 1, 2, 3, 3, 3)):
        knots[i] = float(k)
real_platform, real_machine = sys.platform, platform.machine
try:
    for plat, machine in (("win32", "AMD64"), ("linux", "aarch64"), ("darwin", "arm64")):
        sys.platform, platform.machine = plat, (lambda m=machine: m)
        native._surface_offset_state = None
        before = native._native_surface_offset_calls
        check(native.surface_offset_capability(off._python_surface_offset)
              .startswith(f"not qualified on {plat}/{machine}")
              and native.surface_offset_fit(bump, 0.3, 1e-2, 6, off._python_surface_offset) is None
              and native._native_surface_offset_calls == before,
              f"{plat}/{machine} keeps the Python route")
finally:
    sys.platform, platform.machine = real_platform, real_machine
    native._surface_offset_state = None


def nudged(surface, distance, tolerance, max_refine):
    result, dev, within = off._python_surface_offset(surface, distance, tolerance, max_refine)
    p = result.Points[1, 1]
    result.Points[1, 1] = r3.Point4d(math.nextafter(p.X, math.inf), p.Y, p.Z, p.W)
    return result, dev, within


native._surface_offset_state = None
check("differs" in native.surface_offset_capability(nudged)
      and native.surface_offset_fit(bump, 0.3, 1e-2, 6, nudged) is None,
      "an SDK that fails the witness parity keeps the Python route")
native._surface_offset_state = None
check(native.surface_offset_capability(off._python_surface_offset) == "qualified" or not qualified,
      "the parity check passes again with the real SDK")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
