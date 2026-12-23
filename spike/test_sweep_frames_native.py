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
#    A Roadlike y is the up made square to the tangent, so on a planar rail it is the up.
_tp, tframes = nsf.sweep1_frames_raw(*_quarter_circle_tilted(10.0), style="Roadlike", stations=11)
tup = tframes[5][2]
check(abs(abs(_dot(tup, (0.0, 0.6, 0.8))) - 1.0) < 1e-9, f"tilted planar rail_up wrong: {tup}")
_hz = [nsf.sweep1_frames_raw(*_helical_rail(), style="Roadlike", up=up, stations=21)
       for up in (None, (0.0, 0.0, 1.0))]
check(_hz[0] == _hz[1], "non-planar rail_up must be world Z")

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
    ("malformed CVs", lambda: nsf.sweep1_frames_raw(2, False, [0.0, 1.0], [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 9.0], True, stations=2)),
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
s1_fn = nsf._bindings()[0]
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

# 9. Literal frames, worked out by hand: a straight rail in both styles, and a quarter circle
#    of radius 10 whose tangent at the middle station is (-1, 1, 0)/sqrt(2).
_S = math.sqrt(0.5)
_ALONG_Z = _line((1.0, 2.0, 3.0), (1.0, 2.0, 13.0))


def _same(got, want, tol=1e-12):
    return len(got) == len(want) and all(
        math.dist(g, w) <= tol for fg, fw in zip(got, want) for g, w in zip(fg, fw))


for label, spec, kw, want in (
    # Z x X = Y, then Z x Y = -X; a straight rail never turns the frame.
    ("straight Freeform", _ALONG_Z, {}, [
        ((1, 2, z), (0, 1, 0), (-1, 0, 0), (0, 0, 1)) for z in (3, 8, 13)]),
    # x = tangent x up = Z x Y = -X; y = x x tangent = -X x Z = Y.
    ("straight Roadlike", _ALONG_Z, {"style": "Roadlike", "up": (0, 5, 0)}, [
        ((1, 2, z), (-1, 0, 0), (0, 1, 0), (0, 0, 1)) for z in (3, 8, 13)]),
    # At the start Y x X = -Z and Y x -Z = -X; -Z is the arc's normal, so it is carried along.
    ("arc Freeform", _quarter_circle_xy(), {}, [
        ((10, 0, 0), (0, 0, -1), (-1, 0, 0), (0, 1, 0)),
        ((10 * _S, 10 * _S, 0), (0, 0, -1), (-_S, -_S, 0), (-_S, _S, 0)),
        ((0, 10, 0), (0, 0, -1), (0, -1, 0), (-1, 0, 0))]),
    # The up defaults to the arc's plane normal +Z, and x = tangent x Z points outward.
    ("arc Roadlike", _quarter_circle_xy(), {"style": "roadlike"}, [
        ((10, 0, 0), (1, 0, 0), (0, 0, 1), (0, 1, 0)),
        ((10 * _S, 10 * _S, 0), (_S, _S, 0), (0, 0, 1), (-_S, _S, 0)),
        ((0, 10, 0), (0, 1, 0), (0, 0, 1), (-1, 0, 0))]),
):
    got = nsf.sweep1_frames_raw(*spec, stations=3, **kw)[1]
    check(_same(got, want), f"{label}: {got}")

# 10. Section placement, worked out by hand: a quarter turn about Z taking (1, 2, 3) to
#     (10, 0, 0), alone and with the section doubled in every direction or along the span.
_base = ((1, 2, 3), (1, 0, 0), (0, 1, 0), (0, 0, 1))
_to = [((10, 0, 0), (0, 1, 0), (-1, 0, 0), (0, 0, 1))]
for args, want in (
    ((), (0, -1, 0, 12, 1, 0, 0, -1, 0, 0, 1, -3, 0, 0, 0, 1)),
    (([2.0], False), (0, -2, 0, 14, 2, 0, 0, -2, 0, 0, 2, -6, 0, 0, 0, 1)),
    (([2.0], True), (0, -1, 0, 12, 2, 0, 0, -2, 0, 0, 1, -3, 0, 0, 0, 1)),
):
    got = nsf.section_transforms(_base, _to, *args)
    check(got == [want], f"placement {args}: {got}")
got = nsf.pipe_circle_transform(2.0, (1, 2, 3), (0, 0, 7))
check(got == (0, -1, 0, 1, 1, 0, 0, 2, 0, 0, 1, 3, 0, 0, 0, 1), f"pipe circle: {got}")

# 11. Pipe options: exact only for a plain Freeform pipe; every refusal names its option.
for args, want in (
    ((2, "None", "Freeform", False, False), (True, False)),
    ((2, "flat", "FREEFORM", False, False), (True, True)),
    ((2, "Flat", "Roadlike", False, False), (False, True)),
    ((2, "Flat", "Freeform", True, False), (False, True)),
    ((2, "Flat", "Freeform", False, True), (False, True)),
    ((-1, "Flat", "Freeform", False, False), "pipe radius must be positive (got -1)"),
    ((2, "Round", "Freeform", False, False), "pipe Cap=Round (hemispherical) not implemented"),
    ((2, "Dome", "Freeform", False, False), "pipe cap 'Dome' unknown"),
    ((2, "Flat", "Sideways", False, False), "sweep frame style 'Sideways' not implemented"),
):
    try:
        got = nsf.pipe_plan(*args)
    except ValueError as exc:
        got = str(exc)
    check(got == want if isinstance(want, tuple) else str(got).startswith(want),
          f"pipe options {args}: {got!r}")
try:
    nsf.pipe_circle_transform(2.0, (0, 0, 0), (0, 0, 0))
    got = None
except ValueError as exc:
    got = str(exc)
check(got == "pipe: the rail has no tangent at its start", f"no start tangent: {got!r}")

# 12. End-to-end sweep.py check when rhino3dm is present (Linux PURE_SUITES).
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

    # The exact kernel sweep, only where its frames are the documented ones.
    # The host reads the arc's second argument as a point, so this one runs clockwise: up is -Z.
    bent = r3.NurbsCurve.CreateControlPointCurve(
        [r3.Point3d(*p) for p in ((0, 0, 0), (5, 0, 3), (10, 5, 0), (10, 10, 4))], 3)
    for label, args, want in (
        ("Freeform", (rail, "Freeform", None, True, False), (True, None)),
        ("Roadlike", (rail, "Roadlike", None, True, False), (True, [0.0, 0.0, -1.0])),
        ("up along the normal", (rail, "Roadlike", (0, 0, -3), True, False),
         (True, [0.0, 0.0, -1.0])),
        ("up off the normal", (rail, "Roadlike", (0, 1, 1), True, False), (False, None)),
        ("explicit stations", (rail, "Freeform", None, True, True), (False, None)),
        ("non-planar", (bent, "Freeform", None, False, False), (False, None)),
    ):
        got = nsf.sweep1_route(*args)
        check(got == want, f"route {label}: {got} != {want}")

    # Without the native library every sweep and pipe is refused by name; nothing is built.
    line = r3.LineCurve(r3.Point3d(0, 5, 0), r3.Point3d(20, 5, 0)).ToNurbsCurve()
    span = r3.LineCurve(r3.Point3d(10, 0, 0), r3.Point3d(0, 5, 0)).ToNurbsCurve()
    kept = os.environ.get("NARWHAL_PURE_CORE")
    os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_pure_core_library.bin")
    nsf._reset_for_tests()
    try:
        for label, call in (("sweep1", lambda: sweep.sweep1(rail, sec)),
                            ("pipe", lambda: sweep.pipe(rail, 1.0)),
                            ("pipe circle", lambda: sweep._perp_circle(rail, 1.0)),
                            ("sweep2", lambda: sweep.sweep2(rail, line, span))):
            try:
                got = call()
            except RuntimeError as exc:
                got = exc
            check("native library missing or stale" in str(got),
                  f"{label} without the native library: {got!r}")
    finally:
        if kept is None:
            os.environ.pop("NARWHAL_PURE_CORE")
        else:
            os.environ["NARWHAL_PURE_CORE"] = kept
        nsf._reset_for_tests()

print(f"{checks - len(failures)}/{checks} checks passed")
if failures:
    for msg in failures:
        print("FAIL:", msg)
    sys.exit(1)
print("SWEEP FRAMES NATIVE PASSED")
