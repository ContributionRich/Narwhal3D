#!/usr/bin/env python3
"""Required Rust planar-curve area/centroid and measurement arithmetic.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_planar_area.py

Verifies:
- Python quadrature twins (`_python_planar_curve_area_centroid`, `_green_moments`) and
  runtime parity witnesses (`PLANAR_AREA_QUALIFIED_PLATFORMS`, `_planar_area_witnesses`,
  `_planar_area_parity`) are retired;
- Independent closed forms for circle, rectangle, L-shape centroid, clockwise winding,
  non-planar refusal, tilted-square Newell normal, shoelace area, centroid combination
  with error propagation, and `angle_between`;
- Frozen witness capture probe (`PURE_CORE_PLANAR_AREA_PROBE`) and platform qualification
  record (`linux/x86_64` and `win32/AMD64` qualified; macOS explicitly unqualified);
- Missing library raises `NativeNearestError` with no Python fallback;
- Malformed C ABI calls to all five exports are refused without writing output buffers.
"""
import base64
import importlib.util
import json
import math
import os
import subprocess
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIB_NAME = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
DEFAULT_LIB = (os.path.join(ROOT, "native", "pure_core", "target", "release", LIB_NAME)
               if sys.platform == "win32" else
               os.path.join(ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu",
                            "release", LIB_NAME))
os.environ.setdefault("NARWHAL_PURE_CORE", DEFAULT_LIB)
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


for name in ("nurbs_data", "native_nearest", "arclength", "analysis"):
    load(name)
native = sys.modules["narwhal3d.native_nearest"]
analysis = sys.modules["narwhal3d.analysis"]
checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


print("\n-- Python twins and runtime parity witnesses are retired --")
check(not hasattr(analysis, "_python_planar_curve_area_centroid")
      and not hasattr(analysis, "_green_moments"),
      "Python quadrature twins removed from narwhal3d/analysis.py")
check(not hasattr(native, "PLANAR_AREA_QUALIFIED_PLATFORMS")
      and not hasattr(native, "_planar_area_witnesses")
      and not hasattr(native, "_planar_area_parity"),
      "runtime parity witnesses and platform gate removed from narwhal3d/native_nearest.py")

print("\n-- closed forms: planar_curve_area_centroid --")
circle = r3.Circle(r3.Point3d(1.0, -3.0, 2.0), 2.5).ToNurbsCurve()
before = native._native_planar_area_calls
got = analysis.planar_curve_area_centroid(circle)
check(got is not None and native._native_planar_area_calls == before + 1
      and abs(got[0] - math.pi * 6.25) < 1e-12
      and abs(got[2][0] - 1.0) < 1e-12 and abs(got[2][1] + 3.0) < 1e-12
      and abs(got[2][2] - 2.0) < 1e-12,
      f"circle area pi*r^2 and centre ({got})")

rect_pts = [r3.Point3d(0, 0, 1), r3.Point3d(2, 0, 1), r3.Point3d(2, 3, 1),
            r3.Point3d(0, 3, 1), r3.Point3d(0, 0, 1)]
rect_poly = r3.PolylineCurve(rect_pts)
got = analysis.planar_curve_area_centroid(rect_poly)
check(got is not None and abs(got[0] - 6.0) < 1e-12
      and abs(got[2][0] - 1.0) < 1e-12 and abs(got[2][1] - 1.5) < 1e-12
      and abs(got[2][2] - 1.0) < 1e-12,
      f"rectangle PolylineCurve area and centroid ({got})")

l_pts = [r3.Point3d(0, 0, 2), r3.Point3d(4, 0, 2), r3.Point3d(4, 2, 2),
         r3.Point3d(2, 2, 2), r3.Point3d(2, 4, 2), r3.Point3d(0, 4, 2),
         r3.Point3d(0, 0, 2)]
l_crv = r3.NurbsCurve.Create(False, 1, l_pts)
got = analysis.planar_curve_area_centroid(l_crv)
check(got is not None and abs(got[0] - 12.0) < 1e-12
      and abs(got[2][0] - 5.0 / 3.0) < 1e-12 and abs(got[2][1] - 5.0 / 3.0) < 1e-12
      and abs(got[2][2] - 2.0) < 1e-12,
      f"L-shape area=12 and centroid=(5/3, 5/3, 2) ({got})")

cw_rect = r3.PolylineCurve(list(reversed(rect_pts)))
got_cw = analysis.planar_curve_area_centroid(cw_rect)
check(got_cw is not None and abs(got_cw[0] - 6.0) < 1e-12
      and abs(got_cw[2][0] - 1.0) < 1e-12 and abs(got_cw[2][1] - 1.5) < 1e-12,
      f"clockwise rectangle keeps positive area and same centroid ({got_cw})")

joined = r3.PolyCurve()
for p, q in zip(rect_pts, rect_pts[1:]):
    joined.Append(r3.LineCurve(p, q))
got_joined = analysis.planar_curve_area_centroid(joined)
check(got_joined is not None and abs(got_joined[0] - 6.0) < 1e-12,
      f"closed PolyCurve area=6 ({got_joined})")

saddle = r3.NurbsCurve.Create(False, 1, [
    r3.Point3d(0, 0, 0), r3.Point3d(2, 0, 0), r3.Point3d(2, 2, 1),
    r3.Point3d(0, 2, 0), r3.Point3d(0, 0, 0)])
check(analysis.planar_curve_area_centroid(saddle) is None,
      "non-planar closed curve returns None")
line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(2, 1, 0))
check(analysis.planar_curve_area_centroid(line) is None,
      "open LineCurve returns None")

print("\n-- curve_plane, closed_curve_area, combine_centroids, angle_between --")
u = (1.0 / math.sqrt(2.0), -1.0 / math.sqrt(2.0), 0.0)
v = (1.0 / math.sqrt(6.0), 1.0 / math.sqrt(6.0), -2.0 / math.sqrt(6.0))
pt = lambda a, b: r3.Point3d(a * u[0] + b * v[0], a * u[1] + b * v[1], a * u[2] + b * v[2])
tilted_sq = r3.PolylineCurve([pt(0, 0), pt(3, 0), pt(3, 3), pt(0, 3), pt(0, 0)])
plane = analysis.curve_plane(tilted_sq)
inv_s3 = 1.0 / math.sqrt(3.0)
check(plane is not None and all(abs(c - inv_s3) < 1e-12 for c in plane[1]),
      f"Newell normal of tilted square is (1,1,1)/sqrt(3) ({plane})")
plane_ccw = analysis.curve_plane(rect_poly)
plane_cw = analysis.curve_plane(cw_rect)
check(plane_ccw is not None and plane_cw is not None
      and abs(plane_ccw[1][2] - 1.0) < 1e-12 and abs(plane_cw[1][2] + 1.0) < 1e-12,
      "curve_plane normal flips sign for clockwise winding")
check(analysis.curve_plane(saddle) is None, "curve_plane refuses non-planar curve")

area_sh = analysis.closed_curve_area(circle)
check(area_sh is not None and abs(area_sh - math.pi * 6.25) < 1e-3,
      f"closed_curve_area on circle ({area_sh})")
check(analysis.closed_curve_area(line) is None, "closed_curve_area refuses open curve")

comb = analysis.combine_centroids([
    (2.0, 0.1, (0.0, 0.0, 0.0), (0.01, 0.01, 0.01)),
    (6.0, 0.3, (4.0, 0.0, 0.0), (0.02, 0.02, 0.02)),
])
check(comb is not None and abs(comb[0] - 8.0) < 1e-12 and abs(comb[1] - 0.4) < 1e-12
      and abs(comb[2][0] - 3.0) < 1e-12 and abs(comb[3][0] - 0.0925) < 1e-12,
      f"combine_centroids exact weighted average and error propagation ({comb})")
check(analysis.combine_centroids([]) is None, "combine_centroids([]) returns None")

want_tiny = math.degrees(math.atan(1e-9))
got_tiny = analysis.angle_between((1.0, 0.0, 0.0), (1.0, 1e-9, 0.0))
check(abs(got_tiny - want_tiny) / want_tiny < 1e-12
      and abs(analysis.angle_between((1, 0, 0), (0, 1, 0)) - 90.0) < 1e-12,
      f"angle_between exact and tiny-angle precision ({got_tiny})")
try:
    analysis.angle_between((0, 0, 0), (1, 0, 0))
    raised_zero = False
except ValueError:
    raised_zero = True
check(raised_zero, "angle_between raises ValueError on zero-length vector")

print("\n-- qualification: frozen capture probe and platform record --")
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import check_pure_core as gate  # noqa: E402

library = os.environ["NARWHAL_PURE_CORE"]
try:
    identity = gate.probe_pure_core_planar_area(gate.Path(library))
except ValueError as exc:
    identity = str(exc)
check(identity == gate.PURE_CORE_PLANAR_AREA_IDENTITY,
      "frozen witness probe matches pinned PURE_CORE_PLANAR_AREA_IDENTITY")
check(("linux", "x86_64") in gate.PURE_CORE_PLANAR_AREA_QUALIFIED_PLATFORMS
      and ("win32", "AMD64") in gate.PURE_CORE_PLANAR_AREA_QUALIFIED_PLATFORMS
      and ("darwin", "arm64") not in gate.PURE_CORE_PLANAR_AREA_QUALIFIED_PLATFORMS
      and ("darwin", "x86_64") not in gate.PURE_CORE_PLANAR_AREA_QUALIFIED_PLATFORMS,
      "Linux x86_64 and Windows MSVC qualified; macOS explicitly unqualified")

print("\n-- missing library raises NativeNearestError with no Python fallback --")
saved_env = os.environ.get("NARWHAL_PURE_CORE")
try:
    os.environ["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "does_not_exist_pure_core.bin")
    native._planar_area_cache = None
    missing_ok = True
    for label, fn in (
        ("planar_curve_area_centroid", lambda: analysis.planar_curve_area_centroid(circle)),
        ("curve_plane", lambda: analysis.curve_plane(rect_poly)),
        ("closed_curve_area", lambda: analysis.closed_curve_area(circle)),
        ("combine_centroids", lambda: analysis.combine_centroids(
            [(1.0, 0.0, (0.0, 0.0, 0.0), (0.0, 0.0, 0.0))])),
        ("angle_between", lambda: analysis.angle_between((1, 0, 0), (0, 1, 0))),
    ):
        try:
            fn()
            missing_ok = False
        except native.NativeNearestError:
            pass
    check(missing_ok, "missing library raises NativeNearestError on all five entrypoints")
finally:
    if saved_env is None:
        os.environ.pop("NARWHAL_PURE_CORE", None)
    else:
        os.environ["NARWHAL_PURE_CORE"] = saved_env
    native._planar_area_cache = None

print("\n-- malformed calls to all five exports are refused, writing nothing (child process) --")
PROBE = r"""
import ctypes as c, json, sys
lib = c.CDLL(sys.argv[1])
rec = bytes.fromhex(sys.argv[2])
buf = c.create_string_buffer(rec, len(rec))
out = (c.c_double * 16)(*[-9.0] * 16)
od = c.cast(out, c.c_void_p)

f_area = lib.narwhal_pure_core_planar_area_centroid
f_area.argtypes = [c.c_void_p, c.c_size_t, c.c_void_p, c.c_size_t, c.c_void_p]
f_area.restype = c.c_int32

f_plane = lib.narwhal_pure_core_curve_plane_v1
f_plane.argtypes = [c.c_void_p, c.c_size_t, c.c_void_p]
f_plane.restype = c.c_int32

f_shoe = lib.narwhal_pure_core_closed_curve_area_v1
f_shoe.argtypes = [c.c_void_p, c.c_size_t, c.c_void_p]
f_shoe.restype = c.c_int32

f_comb = lib.narwhal_pure_core_combine_centroids_v1
f_comb.argtypes = [c.c_void_p, c.c_size_t, c.c_void_p]
f_comb.restype = c.c_int32

f_ang = lib.narwhal_pure_core_angle_between_v1
f_ang.argtypes = [c.c_void_p, c.c_void_p, c.c_void_p]
f_ang.restype = c.c_int32

pts = (c.c_double * 9)(0, 0, 0, 1, 0, 0, 0, 1, 0)
u = (c.c_double * 3)(1, 0, 0)
v = (c.c_double * 3)(0, 1, 0)

got = {
    "area_not_record": f_area(None, 0, b"not a record", 12, od),
    "area_null_out": f_area(None, 0, buf, len(rec), None),
    "area_overlap": f_area(None, 0, buf, len(rec), c.cast(buf, c.c_void_p)),
    "plane_null_out": f_plane(pts, 3, None),
    "plane_overlap": f_plane(od, 3, od),
    "shoe_null_out": f_shoe(pts, 3, None),
    "shoe_overlap": f_shoe(od, 3, od),
    "comb_null_out": f_comb(None, 0, None),
    "comb_empty": f_comb(None, 0, od),
    "ang_null_out": f_ang(u, v, None),
    "ang_overlap": f_ang(od, v, od),
}
untouched = list(out) == [-9.0] * 16
good = f_area(None, 0, buf, len(rec), od)
print(json.dumps({"statuses": got, "untouched": untouched, "good": good,
                  "written": -9.0 not in list(out)[:8] and list(out)[8:] == [-9.0] * 8}))
"""
record = base64.b64decode(circle.Encode()["data"])
child = subprocess.run([sys.executable, "-I", "-c", PROBE, os.environ["NARWHAL_PURE_CORE"],
                        record.hex()], capture_output=True, text=True, timeout=60)
result = json.loads(child.stdout or "{}")
want = {
    "area_not_record": 1, "area_null_out": -1, "area_overlap": -1,
    "plane_null_out": -1, "plane_overlap": -1,
    "shoe_null_out": -1, "shoe_overlap": -1,
    "comb_null_out": -1, "comb_empty": 3,
    "ang_null_out": -1, "ang_overlap": -1,
}
check(child.returncode == 0 and result.get("statuses") == want and result.get("untouched")
      and result.get("good") == 0 and result.get("written"),
      f"{len(want)} malformed calls refused with their statuses, nothing written (exit {child.returncode}: {result})")

passed = sum(ok for ok, _ in checks)
print(f"\n{passed}/{len(checks)} passed")
sys.exit(0 if passed == len(checks) else 1)
