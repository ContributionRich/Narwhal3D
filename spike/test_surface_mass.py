#!/usr/bin/env python3
"""Required Rust Gauss-Legendre quadrature for untrimmed NURBS surface area and volume.

Run with the bundled runtime (it carries rhino3dm):
  scripts/run_suite.sh spike/test_surface_mass.py

Verifies:
- Python grid functions (`_face_grid`, `_tri_area`, `analysis_density`,
  `_grid_area_centroid`, `_grid_volume_centroid`) are deleted from `narwhal3d/analysis.py`
  and `_grid_measure` is deleted from `narwhal3d/commands.py`;
- Untrimmed NURBS sphere (r=5): area matches 4*pi*r^2 and volume matches (4/3)*pi*r^3
  within 1e-10 relative, with tight error bounds;
- Loft between two circles (r=5 at z=0 and z=10, exact cylinder as NURBS, no master):
  area matches 100*pi within 1e-10 relative (the retired 64x64 grid had rel err 4.041e-4);
- Trimmed faces without an exact OCCT master are refused by name in `analysis`,
  `AreaCmd`, and `VolumeCmd`;
- Explicit control-net/knots/weights C ABI path works when `Encode()` carries user data;
- Missing library raises `NativeNearestError` with no Python fallback.
"""
import importlib.util
import math
import os
import subprocess
import sys
import types

import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIB_NAME = "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"
DEFAULT_LIB = (os.path.join(ROOT, "native", "pure_core", "target", "release", LIB_NAME)
               if sys.platform == "win32" else
               os.path.join(ROOT, "native", "pure_core", "target", "x86_64-unknown-linux-gnu",
                            "release", LIB_NAME))
os.environ.setdefault("NARWHAL_PURE_CORE", DEFAULT_LIB)

if ROOT not in sys.path:
    sys.path.insert(0, ROOT)

from narwhal3d import analysis, bridge, commands, native_nearest  # noqa: E402

checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


print("\n-- Python grid functions are deleted --")
for sym in ("_face_grid", "_tri_area", "analysis_density",
            "_grid_area_centroid", "_grid_volume_centroid"):
    check(not hasattr(analysis, sym), f"analysis.{sym} deleted")
check(not hasattr(commands, "_grid_measure"), "commands._grid_measure deleted")

print("\n-- Untrimmed NURBS sphere (r=5) --")
sphere = r3.Sphere(r3.Point3d(0, 0, 0), 5.0).ToBrep()
exact_s_area = 4.0 * math.pi * 25.0
exact_s_vol = (4.0 / 3.0) * math.pi * 125.0
before = native_nearest._native_surface_mass_calls
s_area, s_area_err = analysis.surface_area_with_error(sphere)
s_vol, s_vol_err = analysis.solid_volume_with_error(sphere)
check(native_nearest._native_surface_mass_calls >= before + 2,
      "sphere area and volume ran through Rust quadrature")
s_area_rel = abs(s_area - exact_s_area) / exact_s_area
s_vol_rel = abs(s_vol - exact_s_vol) / exact_s_vol
check(s_area_rel < 1e-10 and s_area_err < 1e-10 * exact_s_area,
      f"sphere area matches 4*pi*r^2 within 1e-10 (rel={s_area_rel:.3e}, err={s_area_err:.3e})")
check(s_vol_rel < 1e-10 and s_vol_err < 1e-10 * exact_s_vol,
      f"sphere volume matches (4/3)*pi*r^3 within 1e-10 (rel={s_vol_rel:.3e}, err={s_vol_err:.3e})")

print("\n-- Loft cylinder (r=5, h=10, no master) --")
c1 = r3.Circle(r3.Point3d(0, 0, 0), 5.0).ToNurbsCurve()
c2 = r3.Circle(r3.Point3d(0, 0, 10), 5.0).ToNurbsCurve()
loft = bridge.make_loft(c1, c2)
exact_c_area = 100.0 * math.pi
c_area, c_err = analysis.surface_area_with_error(loft)
c_rel = abs(c_area - exact_c_area) / exact_c_area
check(c_rel < 1e-10 and c_err < 1e-10 * exact_c_area,
      f"loft cylinder area matches 100*pi within 1e-10 (rel={c_rel:.3e}, err={c_err:.3e})")
cmd_got = commands.AreaCmd._one(loft, "LoftCyl")
check(isinstance(cmd_got, tuple) and abs(cmd_got[0] - exact_c_area) / exact_c_area < 1e-10,
      f"AreaCmd._one(loft) returns exact quadrature area ({cmd_got})")

print("\n-- Rectangle, and a face with a hole --")
rect_srf = r3.NurbsSurface.CreateRuledSurface(
    r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(6, 0, 0)),
    r3.LineCurve(r3.Point3d(0, 4, 0), r3.Point3d(6, 4, 0)))
rect = analysis.grid_centroid(rect_srf, solid=False)
check(abs(rect[0] - 24.0) < 1e-12 and math.dist(rect[2], (3.0, 2.0, 0.0)) < 1e-12,
      f"a 6 x 4 rectangle: area 24 about (3, 2, 0) ({rect})")
holed = bridge.make_planar_srf([bridge.make_rectangle((0, 0, 0), (6, 4, 0)),
                                bridge.make_circle((2, 2, 0), 1.0)])[0]
got = commands.AreaCmd._one(holed, "Holed")
check(isinstance(got, tuple) and abs(got[0] - 20.858407346410207) < 1e-9,
      f"a 6 x 4 rectangle with a hole of radius 1: 24 - pi, by the exact kernel ({got})")

print("\n-- Trimmed faces with no master are refused by name --")
disc_curve = r3.Circle(r3.Point3d(0, 0, 0), 3.0).ToNurbsCurve()
trimmed_disc = r3.Brep.CreateTrimmedPlane(r3.Plane.WorldXY(), disc_curve)
raised_area = ""
try:
    analysis.surface_area_with_error(trimmed_disc)
except analysis.TrimmedFaceError as exc:
    raised_area = str(exc)
check("trimmed face" in raised_area.lower(),
      f"trimmed planar disc refused by name in analysis ({raised_area!r})")
area_msg = commands.AreaCmd._one(trimmed_disc, "TrimDisc")
check(isinstance(area_msg, str) and "TrimDisc" in area_msg and "trimmed face" in area_msg.lower(),
      f"AreaCmd refuses trimmed face by name ({area_msg!r})")

capped_cyl = r3.Cylinder(r3.Circle(r3.Point3d(0, 0, 0), 5.0), 10.0).ToBrep(True, True)
raised_vol = ""
try:
    analysis.solid_volume_with_error(capped_cyl)
except analysis.TrimmedFaceError as exc:
    raised_vol = str(exc)
check("trimmed face" in raised_vol.lower(),
      f"capped cylinder with trimmed caps refused by name ({raised_vol!r})")


class _FakeCtx:
    def __init__(self, objs):
        self._objs = objs

    def geom_by_name(self, name):
        return self._objs.get(name)

    def selected_objects(self):
        return []


vcmd = commands.VolumeCmd()
vcmd.args = ["CappedCyl"]
v_msg, v_done = vcmd.execute(_FakeCtx({"CappedCyl": capped_cyl}))
check(v_done and "CappedCyl" in v_msg and "trimmed face" in v_msg.lower(),
      f"VolumeCmd refuses trimmed-cap cylinder by name ({v_msg!r})")

print("\n-- Box exact area/volume and explicit array C ABI path --")
box = r3.Brep.CreateFromBox(
    r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(2, 2, 2))))
check(abs(analysis.surface_area(box) - 24.0) < 1e-12, "box area == 24")
check(abs(analysis.solid_volume(box) - 8.0) < 1e-12, "box volume == 8")

# Attach a user string so Encode() carries user data and exercises the explicit-array export.
loft_ud = loft.Duplicate()
loft_ud.SetUserString("k", "v")
ud_area, _ = analysis.surface_area_with_error(loft_ud)
check(abs(ud_area - exact_c_area) / exact_c_area < 1e-10,
      f"explicit control-net/knots/weights C ABI path matches 100*pi ({ud_area})")

print("\n-- Missing library raises NativeNearestError with no Python fallback --")
env = dict(os.environ)
env["NARWHAL_PURE_CORE"] = os.path.join(ROOT, "nonexistent_pure_core_missing.bin")
probe = (
    "import importlib.util, os, sys, types, rhino3dm as r3\n"
    f"root = {ROOT!r}\n"
    "pkg = types.ModuleType('narwhal3d'); pkg.__path__ = [os.path.join(root, 'narwhal3d')]\n"
    "sys.modules['narwhal3d'] = pkg\n"
    "for n in ('nurbs_data', 'native_nearest'):\n"
    "    s = importlib.util.spec_from_file_location('narwhal3d.' + n, os.path.join(root, 'narwhal3d', n + '.py'))\n"
    "    m = importlib.util.module_from_spec(s); sys.modules[s.name] = m; setattr(pkg, n, m); s.loader.exec_module(m)\n"
    "nn = sys.modules['narwhal3d.native_nearest']\n"
    "ns = r3.Sphere(r3.Point3d(0,0,0), 1.0).ToNurbsSurface()\n"
    "try:\n"
    "    nn.nurbs_surface_mass(ns)\n"
    "except nn.NativeNearestError:\n"
    "    sys.exit(0)\n"
    "sys.exit(2)\n"
)
res = subprocess.run([sys.executable, "-c", probe], env=env, check=False)
check(res.returncode == 0, "missing library raises NativeNearestError with no fallback")

failed = [label for ok, label in checks if not ok]
print(f"\n{len(checks) - len(failed)}/{len(checks)} passed")
if failed:
    sys.exit(1)
