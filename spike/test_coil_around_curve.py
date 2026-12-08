"""Native DLL parity, RMF geometry, smoothness and refusal tests for AroundCurve coils."""
import importlib.util
import math
import os
import sys
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def _default_lib_path():
    if sys.platform == "win32":
        candidates = (
            os.path.join(ROOT, "native", "pure_core", "target", "release", "narwhal_pure_core.dll"),
            os.path.join(ROOT, "narwhal3d", "native", "narwhal_pure_core.dll"),
        )
    elif sys.platform == "darwin":
        candidates = (
            os.path.join(ROOT, "native", "pure_core", "target", "release", "libnarwhal_pure_core.dylib"),
            os.path.join(ROOT, "narwhal3d", "native", "libnarwhal_pure_core.dylib"),
        )
    else:
        candidates = (
            os.path.join(ROOT, "native", "pure_core", "target",
                         "x86_64-unknown-linux-gnu", "release", "libnarwhal_pure_core.so"),
            os.path.join(ROOT, "native", "pure_core", "target", "release", "libnarwhal_pure_core.so"),
            os.path.join(ROOT, "narwhal3d", "native", "libnarwhal_pure_core.so"),
        )
    for path in candidates:
        if os.path.isfile(path):
            return path
    return candidates[0]


if not os.environ.get("NARWHAL_PURE_CORE"):
    os.environ["NARWHAL_PURE_CORE"] = _default_lib_path()

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [os.path.join(ROOT, "narwhal3d")]
sys.modules["narwhal3d"] = pkg

spec = importlib.util.spec_from_file_location(
    "narwhal3d.native_coil", os.path.join(ROOT, "narwhal3d", "native_coil.py"))
native_coil = importlib.util.module_from_spec(spec)
sys.modules["narwhal3d.native_coil"] = native_coil
pkg.native_coil = native_coil
spec.loader.exec_module(native_coil)

checks = []


def check(condition, label):
    checks.append((bool(condition), label))


def _dist(a, b):
    return math.sqrt(sum((x - y) ** 2 for x, y in zip(a, b)))


def _unpack_poles(poles):
    return [(poles[3 * i], poles[3 * i + 1], poles[3 * i + 2])
            for i in range(len(poles) // 3)]


def _c1_check(poles):
    """Verify exact C1 tangent continuity across every internal cubic Bezier boundary."""
    pts = _unpack_poles(poles)
    spans = (len(pts) - 1) // 3
    max_tan_err = 0.0
    for s in range(1, spans):
        p_prev = pts[3 * s - 1]
        p_mid = pts[3 * s]
        p_next = pts[3 * s + 1]
        left = tuple(p_mid[k] - p_prev[k] for k in range(3))
        right = tuple(p_next[k] - p_mid[k] for k in range(3))
        scale = max(math.sqrt(sum(c * c for c in left)),
                    math.sqrt(sum(c * c for c in right)), 1e-12)
        max_tan_err = max(max_tan_err, _dist(left, right) / scale)
    return max_tan_err


def _line_spine(n, length):
    pts = [(0.0, 0.0, length * i / (n - 1)) for i in range(n)]
    tans = [(0.0, 0.0, 1.0) for _ in range(n)]
    return pts, tans, length


def _circle_spine(n, major_r, sweep):
    pts = []
    tans = []
    for i in range(n):
        a = sweep * i / (n - 1)
        pts.append((major_r * math.cos(a), major_r * math.sin(a), 0.0))
        tans.append((-math.sin(a), math.cos(a), 0.0))
    return pts, tans, major_r * sweep


def _space_curve_spine(n):
    # Smooth 3D helical spine: C(u) = (6 cos(pi*u), 6 sin(pi*u), 8*u), constant speed.
    pts = []
    tans = []
    speed = math.hypot(6.0 * math.pi, 8.0)
    for i in range(n):
        u = i / (n - 1)
        a = math.pi * u
        pts.append((6.0 * math.cos(a), 6.0 * math.sin(a), 8.0 * u))
        tans.append((-6.0 * math.pi * math.sin(a) / speed,
                     6.0 * math.pi * math.cos(a) / speed,
                     8.0 / speed))
    return pts, tans, speed


native_coil._reset_for_tests()

# 1. Straight-line spine parity with axis-based Helix & Spiral
pts, tans, length = _line_spine(65, 10.0)
straight = native_coil.plan((0, 0, 0), (0, 0, 10), (1, 0, 0), 2.0, 2.0, 3.0, False, 0.001)
around = native_coil.plan_around_curve(pts, tans, length, (1, 0, 0), 2.0, 2.0, 3.0, False, 0.001)
s_pts = _unpack_poles(straight[0])
a_pts = _unpack_poles(around[0])
check(around[3] <= 0.001 and _dist(a_pts[0], s_pts[0]) < 1e-12
      and _dist(a_pts[-1], s_pts[-1]) < 1e-10,
      "straight-line AroundCurve Helix matches straight-axis endpoints and tolerance")
check(_c1_check(around[0]) < 1e-10,
      "straight-line AroundCurve Helix is C1 tangent-continuous at every internal knot")

# Variable-radius Spiral + ReverseTwist on straight line
sp_fwd = native_coil.plan_around_curve(pts, tans, length, (1, 0, 0), 1.0, 3.5, 2.0, False, 0.001)
sp_rev = native_coil.plan_around_curve(pts, tans, length, (1, 0, 0), 1.0, 3.5, 2.0, True, 0.001)
fwd_pts = _unpack_poles(sp_fwd[0])
rev_pts = _unpack_poles(sp_rev[0])
check(_dist(fwd_pts[0], (1.0, 0.0, 0.0)) < 1e-12
      and _dist(fwd_pts[-1], (3.5, 0.0, 10.0)) < 1e-10
      and fwd_pts[1][1] > 0.0 and rev_pts[1][1] < 0.0,
      "AroundCurve Spiral interpolates radius and honors ReverseTwist")

# 2. Circular torus coil (OURS: rotation-minimizing frame has zero spurious twist)
c_pts, c_tans, c_len = _circle_spine(129, 10.0, math.tau)
torus = native_coil.plan_around_curve(c_pts, c_tans, c_len, (0, 0, 1), 1.5, 1.5, 6.0, False, 0.001)
t_poles = _unpack_poles(torus[0])
check(_dist(t_poles[0], (10.0, 0.0, 1.5)) < 1e-11
      and _dist(t_poles[-1], (10.0, 0.0, 1.5)) < 1e-6,
      "RMF torus Helix closes with zero spurious twist after integer turns")
spans = torus[2]
max_r_err = 0.0
for s in range(spans + 1):
    p = t_poles[3 * s]
    rho = math.hypot(p[0], p[1])
    max_r_err = max(max_r_err, abs(math.hypot(rho - 10.0, p[2]) - 1.5))
check(max_r_err < 1e-4 and _c1_check(torus[0]) < 1e-9,
      f"RMF torus Helix maintains exact minor radius and C1 continuity (r_err={max_r_err:.3g})")

# Variable-radius Spiral around semicircular arc
arc_pts, arc_tans, arc_len = _circle_spine(97, 8.0, math.pi)
arc_sp = native_coil.plan_around_curve(arc_pts, arc_tans, arc_len, (0, 0, 1), 0.75, 2.25, 4.0, False, 0.001)
ap = _unpack_poles(arc_sp[0])
r0_actual = math.hypot(math.hypot(ap[0][0], ap[0][1]) - 8.0, ap[0][2])
r1_actual = math.hypot(math.hypot(ap[-1][0], ap[-1][1]) - 8.0, ap[-1][2])
check(abs(r0_actual - 0.75) < 1e-10 and abs(r1_actual - 2.25) < 1e-6,
      "AroundCurve Spiral around arc matches exact start and end radii")

# In-plane radial (+X) around semicircular arc verifies RMF transport across 180 deg turn
in_plane = native_coil.plan_around_curve(arc_pts, arc_tans, arc_len, (1, 0, 0), 1.5, 1.5, 3.0, False, 0.001)
ip_poles = _unpack_poles(in_plane[0])
check(_dist(ip_poles[0], (9.5, 0.0, 0.0)) < 1e-11
      and _dist(ip_poles[-1], (-9.5, 0.0, 0.0)) < 1e-6,
      "in-plane RMF transports radial vector smoothly across 180-degree semicircular spine")

# 3. Non-planar 3D space curve spine
sc_pts, sc_tans, sc_len = _space_curve_spine(129)
sc_coil = native_coil.plan_around_curve(sc_pts, sc_tans, sc_len, (1, 0, 0), 1.0, 2.0, 5.0, False, 0.001)
sc_poles = _unpack_poles(sc_coil[0])
check(sc_coil[3] <= 0.001 and _c1_check(sc_coil[0]) < 1e-9
      and abs(_dist(sc_poles[0], sc_pts[0]) - 1.0) < 1e-10
      and abs(_dist(sc_poles[-1], sc_pts[-1]) - 2.0) < 1e-5,
      "3D space-curve AroundCurve Spiral is C1 smooth and matches endpoint radii")
check(native_coil._native_around_calls >= 6,
      "native_coil.plan_around_curve executed in Rust without Python fallback")

# 4. Explicit refusals
def _expect_error(exc_type, fn, *args):
    try:
        fn(*args)
    except exc_type as exc:
        return str(exc)
    return None


err_zero_len = _expect_error(
    ValueError, native_coil.plan_around_curve, pts, tans, 0.0, (1, 0, 0), 1.0, 1.0, 2.0, False, 0.01)
check(err_zero_len is not None and "degenerate" in err_zero_len,
      "zero-length spine is refused explicitly")

err_collapsed = _expect_error(
    ValueError, native_coil.plan_around_curve,
    [(0.0, 0.0, 0.0)] * 17, [(0.0, 0.0, 1.0)] * 17, 5.0, (1, 0, 0), 1.0, 1.0, 2.0, False, 0.01)
check(err_collapsed is not None and "degenerate" in err_collapsed,
      "collapsed spine points are refused explicitly")

err_bad_rad = _expect_error(
    ValueError, native_coil.plan_around_curve, pts, tans, length, (1, 0, 0), 0.0, 1.0, 2.0, False, 0.01)
check(err_bad_rad is not None and "positive" in err_bad_rad,
      "zero radius is refused explicitly")

err_bad_turns = _expect_error(
    ValueError, native_coil.plan_around_curve, pts, tans, length, (1, 0, 0), 1.0, 1.0, -2.0, False, 0.01)
check(err_bad_turns is not None and "positive" in err_bad_turns,
      "negative turns are refused explicitly")

err_nan = _expect_error(
    ValueError, native_coil.plan_around_curve, pts, tans, length, (float("nan"), 0, 0), 1.0, 1.0, 2.0, False, 0.01)
check(err_nan is not None and "finite" in err_nan,
      "non-finite input is refused explicitly")

err_parallel = _expect_error(
    ValueError, native_coil.plan_around_curve, pts, tans, length, (0, 0, 1), 1.0, 1.0, 2.0, False, 0.01)
check(err_parallel is not None and "parallel" in err_parallel,
      "radial parallel to start tangent is refused explicitly")

# Missing native library -> RuntimeError (zero silent Python fallback)
saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core_lib.dll")
    native_coil._reset_for_tests()
    err_missing = _expect_error(
        RuntimeError, native_coil.plan_around_curve,
        pts, tans, length, (1, 0, 0), 1.0, 1.0, 2.0, False, 0.01)
    check(err_missing is not None and "missing or incompatible" in err_missing,
          "missing native library raises RuntimeError with zero Python fallback")
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env

# Verify recovery after failed load WITHOUT _reset_for_tests()
recovered = native_coil.plan_around_curve(pts, tans, length, (1, 0, 0), 1.0, 1.0, 2.0, False, 0.01)
check(recovered is not None and recovered[3] <= 0.01,
      "planner recovers on next call after library path becomes available without cache reset")
native_coil._reset_for_tests()

for passed, label in checks:
    print("[%s] %s" % ("PASS" if passed else "FAIL", label))
failed = sum(not passed for passed, _ in checks)
print("\n%d/%d passed" % (len(checks) - failed, len(checks)))
raise SystemExit(1 if failed else 0)
