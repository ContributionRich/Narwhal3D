#!/usr/bin/env python3
"""Surface offsets (OffsetSrf) run in Rust only: the host adapter, its named refusals, and the probe.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_surface_offset.py

`native_nearest.surface_offset_fit` hands a `NurbsSurface`'s `Encode()` record to Rust
(native/pure_core/src/surface_offset.rs). The Python
twin is retired: its answers are frozen as Rust fixtures
(native/pure_core/tests/fixtures/surface_offset_random_linux.txt, replayed bit for bit by
`the_export_reproduces_the_retired_python_route`). This suite checks the host side: fits, the
record refetch past the first buffer, the fold warning, the named refusals OffsetSrf reports,
the required library, and the pure-core probe.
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


for name in ("nurbs_data", "native_nearest"):
    load(name)
native = sys.modules["narwhal3d.native_nearest"]
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def routed(surface, distance, tolerance, max_refine=6):
    """((surface, deviation or reason, within tolerance), whether the Rust export ran once)."""
    before = native._native_surface_offset_calls
    result = native.surface_offset_fit(surface, distance, tolerance, max_refine)
    return result, native._native_surface_offset_calls == before + 1


def grid(nu, nv, z, order=4, rational=False, weight=None):
    s = r3.NurbsSurface.Create(3, rational, order, order, nu, nv)
    for i in range(nu):
        for j in range(nv):
            w = weight(i, j) if weight else 1.0
            s.Points[i, j] = r3.Point4d(i * 2.0 * w, j * 2.0 * w, z(i, j) * w, w)
    for knots, n in ((s.KnotsU, nu), (s.KnotsV, nv)):
        for i in range(n + order - 2):
            knots[i] = float(min(max(i - order + 2, 0), n - order + 1))
    return s


print("\n-- fits --")
bump = grid(6, 6, lambda i, j: 1.0 if 2 <= i < 4 and 2 <= j < 4 else 0.0)
(got, dev, within), by_rust = routed(bump, 0.3, 1e-2)
check(by_rust and isinstance(got, r3.NurbsSurface) and within
      and 0 < dev <= 1e-2 and got.Points.CountU > 6,
      f"a bump is refined to the tolerance in Rust (deviation {dev:.2e})")
(got, dev, within), by_rust = routed(bump, 0.3, 1e-9, 1)
check(by_rust and got is not None and not within and dev > 1e-9,
      "a tolerance no round meets keeps the last round's surface and says so")
big = grid(10, 10, lambda i, j: math.sin(i) * math.cos(j) * 1.5)
(got, dev, within), by_rust = routed(big, 0.5, 1e-3)
check(by_rust and got.Points.CountU * got.Points.CountV * 24 > (1 << 19),
      f"a surface larger than the first buffer ({got.Points.CountU} x "
      f"{got.Points.CountV} controls) is fetched again at its size")
(got, reason, within), by_rust = routed(big, -6.0, 1e-2)
check(by_rust and got is None and not within and reason == native.SURFACE_OFFSET_FOLDED
      and reason.startswith("offset inverts the surface (|distance| exceeds the radius of"),
      "an offset past the radius of curvature is refused as a fold")
plane = grid(2, 2, lambda i, j: 1.0, order=2)
(got, dev, within), by_rust = routed(plane, 0.25, 1e-3)
check(by_rust and within and dev < 1e-12
      and all(abs(got.Points[i, j].Z - 1.25) < 1e-12 for i in range(2) for j in range(2)),
      "a plane offsets exactly")
(got, dev, within), by_rust = routed(r3.Sphere(r3.Point3d(1, 2, 3), 4.0).ToNurbsSurface(), 0.5, 1e-2)
check(by_rust and got is not None and got.IsRational,
      "a rational sphere (singular poles) offsets in Rust")

print("\n-- named refusals (OffsetSrf reports the reason) --")
weightless = grid(2, 2, lambda i, j: 0.0, order=2, rational=True,
                  weight=lambda i, j: 0.0 if (i, j) == (0, 0) else 1.0)
(got, reason, within), by_rust = routed(weightless, 0.3, 1e-2)
check(by_rust and got is None and reason == native.SURFACE_OFFSET_DECLINED,
      f"a zero weight is refused by name: {reason!r}")
real_fn = native._surface_offset_binding()
try:
    native._surface_offset_fn = lambda *args: -3
    (got, reason, within), by_rust = routed(bump, 0.3, 1e-2)
    check(by_rust and got is None and reason == native.SURFACE_OFFSET_TOO_LARGE,
          f"a refinement past the control point limit is refused by name: {reason!r}")
    native._surface_offset_fn = lambda *args: 2
    try:
        native.surface_offset_fit(bump, 0.3, 1e-2, 6)
        raised = False
    except native.NativeNearestError:
        raised = True
    check(raised, "an unknown export status raises; it is never offset another way")
finally:
    native._surface_offset_fn = real_fn
for bad in ((bump, float("nan"), 1e-2, 6), (bump, 0.3, float("nan"), 6), (bump, 0.3, 1e-2, 11),
            (r3.Sphere(r3.Point3d(0, 0, 0), 1.0), 0.3, 1e-2, 6)):
    try:
        native.surface_offset_fit(*bad)
        raised = False
    except ValueError:
        raised = True
    check(raised, f"surface_offset_fit refuses {type(bad[0]).__name__} {bad[1:]}")
check(not os.path.exists(os.path.join(ROOT, "narwhal3d", "offset.py"))  # retired (#1236)
      and not hasattr(native, "surface_offset_capability")
      and not hasattr(native, "SURFACE_OFFSET_QUALIFIED_PLATFORMS")
      and not hasattr(native, "_surface_offset_parity"),
      "the Python twin, its parity check and the platform gate are gone")

print("\n-- the library is required --")
real_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "no-such-library.so")
    native._surface_offset_fn = None
    try:
        native.surface_offset_fit(bump, 0.3, 1e-2, 6)
        raised = False
    except native.NativeNearestError:
        raised = True
    check(raised, "a missing library raises NativeNearestError; there is no Python fallback")
finally:
    os.environ["NARWHAL_PURE_CORE"] = real_env
    native._surface_offset_fn = None

print("\n-- the probe --")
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
passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
