"""Focused tests for required Rust Sweep1/Sweep2 frames (`native_sweep_frames`)."""
import ctypes as C
import importlib.util
import math
import os
from pathlib import Path
import sys
import types

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules.setdefault("narwhal3d", pkg)


def _load(name, relpath):
    spec = importlib.util.spec_from_file_location(name, ROOT / relpath)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


nsf = _load("narwhal3d.native_sweep_frames", "narwhal3d/native_sweep_frames.py")

if not os.environ.get("NARWHAL_PURE_CORE"):
    lib_name = nsf._library_name()
    for cand in (
        ROOT / "native/pure_core/target/release" / lib_name,
        ROOT / "native/pure_core/target/x86_64-unknown-linux-gnu/release" / lib_name,
        ROOT / "narwhal3d/native" / lib_name,
    ):
        if cand.is_file():
            os.environ["NARWHAL_PURE_CORE"] = str(cand)
            break

failures = []
checks = 0


def check(cond, msg):
    global checks
    checks += 1
    if not cond:
        failures.append(msg)


def _dot(a, b):
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _quarter_circle_xy(r=10.0):
    w = math.sqrt(0.5)
    return (3, True, [0.0, 0.0, 1.0, 1.0],
            [r, 0.0, 0.0, 1.0, r * w, r * w, 0.0, w, 0.0, r, 0.0, 1.0], False)


def _quarter_circle_tilted(r=10.0):
    w = math.sqrt(0.5)
    return (3, True, [0.0, 0.0, 1.0, 1.0],
            [r, 0.0, 0.0, 1.0,
             r * w, 0.8 * r * w, -0.6 * r * w, w,
             0.0, 0.8 * r, -0.6 * r, 1.0], False)


def _helical_rail():
    pts = [
        (5.0, 0.0, 0.0), (5.0, 4.0, 1.0), (0.0, 6.0, 2.5), (-5.0, 4.0, 4.2),
        (-6.0, -1.0, 6.0), (-2.0, -6.0, 8.0), (4.0, -5.0, 10.2), (7.0, 0.0, 12.5),
    ]
    cvs = [v for p in pts for v in (p[0], p[1], p[2], 1.0)]
    knots = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 5.0, 5.0]
    return (4, False, knots, cvs, False)


def _line(p0, p1):
    return (2, False, [0.0, 1.0], [*p0, 1.0, *p1, 1.0], True)


# 1. Fail-closed missing / empty library check (no Python fallback).
saved_env = os.environ.get("NARWHAL_PURE_CORE")
for bad in ("", str(ROOT / "nonexistent_pure_core_library.bin")):
    os.environ["NARWHAL_PURE_CORE"] = bad
    nsf._reset_for_tests()
    raised = False
    try:
        nsf.sweep1_frames_raw(*_quarter_circle_xy(), stations=5)
    except nsf.NativeSweepFramesUnavailable:
        raised = True
    check(raised, f"missing/empty library {bad!r} must raise NativeSweepFramesUnavailable")
if saved_env is not None:
    os.environ["NARWHAL_PURE_CORE"] = saved_env
else:
    os.environ.pop("NARWHAL_PURE_CORE", None)
nsf._reset_for_tests()

# 2. Unknown styles refuse by name.
for style in ("Developable", "AlignWithSurface", "RoadlikeTop"):
    err = None
    try:
        nsf.sweep1_frames_raw(*_quarter_circle_xy(), style=style, stations=5)
    except ValueError as exc:
        err = str(exc)
    check(err is not None and f"'{style}'" in err, f"style {style!r} must refuse by name: {err!r}")

# 3. Quarter-circle Freeform RMF: analytic arc-length stations & zero twist.
before = nsf._native_calls
params, frames = nsf.sweep1_frames_raw(*_quarter_circle_xy(10.0), style="Freeform", stations=11)
check(nsf._native_calls == before + 1, "native call counter incremented")
check(len(params) == 11 and len(frames) == 11, f"expected 11 stations, got {len(frames)}")
for i, (o, x, y, z) in enumerate(frames):
    theta = (math.pi / 2.0) * i / 10.0
    check(math.dist(o, (10.0 * math.cos(theta), 10.0 * math.sin(theta), 0.0)) < 1e-9,
          f"quarter-circle station {i} origin mismatch: {o}")
    check(math.dist(x, (0.0, 0.0, -1.0)) < 1e-11, f"quarter-circle station {i} x drifted: {x}")

# 4. 3D helical rail Freeform RMF: strict orthogonality (catches single-reflection mutant).
_hp, hframes = nsf.sweep1_frames_raw(*_helical_rail(), style="Freeform", stations=31)
max_xz = max(abs(_dot(x, z)) for _o, x, _y, z in hframes)
check(max_xz < 1e-12, f"helical RMF x.z must be < 1e-12, got {max_xz:.2e}")

# 5. Planar tilted rail Roadlike up = plane normal; non-planar rail up = world Z.
_tp, tup = nsf.rail_stations_raw(*_quarter_circle_tilted(10.0), stations=11)
check(abs(abs(_dot(tup, (0.0, 0.6, 0.8))) - 1.0) < 1e-9, f"tilted planar rail_up wrong: {tup}")
_hp2, hup = nsf.rail_stations_raw(*_helical_rail(), stations=21)
check(hup == (0.0, 0.0, 1.0), f"non-planar rail_up must be world Z, got {hup}")

# 6. Sweep2 varying separation: scale 1.0 -> 3.0 at normalised arc-length fractions.
bf, s2f, s2s = nsf.sweep2_frames_raw(
    _quarter_circle_xy(10.0), _line((12.0, 0.0, 0.0), (0.0, 16.0, 0.0)),
    (10.0, 0.0, 0.0), (12.0, 0.0, 0.0), stations=9)
check(abs(s2s[0] - 1.0) < 1e-12 and abs(s2s[-1] - 3.0) < 1e-12,
      f"sweep2 scales start/end wrong: {s2s[0]}, {s2s[-1]}")

# 7. Error refusals: degenerate up, parallel up, coincident section, meeting rails,
#    excessive station count, and non-multiple-of-4 CV buffer; Freeform ignores up.
for label, fn in (
    ("degenerate up", lambda: nsf.sweep1_frames_raw(*_quarter_circle_xy(), style="Roadlike", up=(0, 0, 0), stations=3)),
    ("parallel up", lambda: nsf.sweep1_frames_raw(*_line((0, 0, 0), (0, 0, 10)), style="Roadlike", up=(0, 0, 1), stations=3)),
    ("coincident section", lambda: nsf.sweep2_frames_raw(_line((0, 0, 0), (10, 0, 0)), _line((0, 5, 0), (10, 5, 0)), (1, 1, 0), (1, 1, 0), stations=3)),
    ("meeting rails", lambda: nsf.sweep2_frames_raw(_line((0, 0, 0), (10, 0, 0)), _line((0, 0, 0), (10, 0, 0)), (0, 0, 0), (0, 5, 0), stations=3)),
    ("huge stations", lambda: nsf.sweep1_frames_raw(*_quarter_circle_xy(), stations=100_000_000)),
    ("malformed CVs", lambda: nsf.rail_stations_raw(2, False, [0.0, 1.0], [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 9.0], True, stations=2)),
):
    raised = False
    try:
        fn()
    except ValueError:
        raised = True
    check(raised, f"{label} must raise ValueError")

_fp_ign, _ff_ign = nsf.sweep1_frames_raw(*_quarter_circle_xy(), style="Freeform", up=(0.0, 0.0, math.nan), stations=3)
check(len(_ff_ign) == 3, "Freeform must ignore up parameter")

# 8. Direct C ABI STATUS_SHORT and overlap rejection.
st_fn, s1_fn, _s2_fn, _lib = nsf._bindings()
_o, _r, _k, _c, _lin = _quarter_circle_xy(10.0)
_ka, _kp = nsf._doubles(_k)
_ca, _cp = nsf._doubles(_c)
_nout = C.c_size_t(0)
rc_short = s1_fn(_o, _kp, len(_ka), _cp, len(_ca) // 4, 1, 0, 0, 0, nsf._DP(), 5, 1e-9,
                 nsf._DP(), 0, nsf._DP(), 0, C.byref(_nout))
check(rc_short == 1 and _nout.value == 5, f"expected STATUS_SHORT(5), got rc={rc_short}, n={_nout.value}")
_buf = (C.c_double * 60)()
rc_ov = s1_fn(_o, _kp, len(_ka), _cp, len(_ca) // 4, 1, 0, 0, 0, nsf._DP(), 5, 1e-9,
              _buf, 60, _buf, 5, C.byref(_nout))
check(rc_ov == -1, f"expected overlap ERR_NULL(-1), got {rc_ov}")

# 9. End-to-end sweep.py check when rhino3dm is present (Linux PURE_SUITES).
try:
    import rhino3dm as r3
except ImportError:
    r3 = None

if r3 is not None:
    sweep = _load("narwhal3d.sweep", "narwhal3d/sweep.py")
    rail = r3.NurbsCurve.CreateFromArc(
        r3.Arc(r3.Point3d(10, 0, 0), r3.Vector3d(0, 1, 0), r3.Point3d(0, 10, 0)))
    sec = r3.Circle(r3.Point3d(10, 0, 0), 1.0).ToNurbsCurve()
    secs = sweep.sweep1_sections(rail, sec, style="Freeform", stations=7)
    check(len(secs) == 7, f"sweep1_sections returned {len(secs)} != 7")

print(f"{checks - len(failures)}/{checks} checks passed")
if failures:
    for msg in failures:
        print("FAIL:", msg)
    sys.exit(1)
print("SWEEP FRAMES NATIVE PASSED")
