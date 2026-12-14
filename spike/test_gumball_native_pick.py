"""Gumball handle picking: selection_core distances, ui_core choice, no Python twin.

Run under Blender (the parity reference is Blender's own `location_3d_to_region_2d`):
  NARWHAL_SELECTION_CORE=$PWD/native/selection_core/target/release/libnarwhal_selection_core.so \
      tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
      --python spike/test_gumball_native_pick.py

Drives the real `ui._gumball_pick` (selection_core projects and measures the cached
world hot polylines; ui_core `narwhal_ui_gumball_pick` chooses) on built widgets and on
hand-made handles for the edge cases: a point that does not project (a None gap), an
empty polyline, a single point, the menu-ball tolerance and an exact tie. The retired
Python projection/pick twin is gone, so a missing native query must refuse by name.
Also covers `gumball.build_cached`.
"""
import math
import os
import random
import sys
import time
import types

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.environ.setdefault("NARWHAL_SELECTION_CORE", os.path.join(
    ROOT, "artifacts", "selection-core", "linux-x86_64", "libnarwhal_selection_core.so"))
sys.path.insert(0, ROOT)

from mathutils import Matrix, Vector  # noqa: E402

from narwhal3d import gumball, native_selection, ui  # noqa: E402

checks = []


def check(ok, label):
    checks.append((bool(ok), label))
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")


def perspective(eye, width=1200, height=800, fov_deg=50.0):
    eye = Vector(eye)
    forward = (-eye).normalized()
    right = forward.cross(Vector((0, 0, 1)))
    right = right.normalized() if right.length > 1e-9 else Vector((1, 0, 0))
    up = right.cross(forward)
    view = Matrix(((*right, -right.dot(eye)), (*up, -up.dot(eye)),
                   (*(-forward), forward.dot(eye)), (0, 0, 0, 1)))
    f = 1.0 / math.tan(math.radians(fov_deg / 2))
    near, far = 0.5, 5000.0
    proj = Matrix(((f * height / width, 0, 0, 0), (0, f, 0, 0),
                   (0, 0, (far + near) / (near - far), 2 * far * near / (near - far)),
                   (0, 0, -1, 0)))
    return (types.SimpleNamespace(perspective_matrix=proj @ view),
            types.SimpleNamespace(width=width, height=height, x=0, y=0), tuple(forward))


class Plane:
    origin = (0.0, 0.0, 0.0)
    xaxis = (1.0, 0.0, 0.0)
    yaxis = (0.0, 1.0, 0.0)
    zaxis = (0.0, 0.0, 1.0)


def choice(handles, region, rv3d, mouse):
    return ui._gumball_pick(handles, region, rv3d, mouse)


check(native_selection.available(), f"selection_core loads ({native_selection.backend_status()})")

print("\n-- built widgets: each arrow tip picks its own arrow --")
for name, eye in (("oblique", (300.0, -400.0, 250.0)), ("top-ish", (40.0, -60.0, 600.0))):
    rv3d, region, view_dir = perspective(eye)
    handles = gumball.build_cached((0, 0, 0), Plane(), 60.0, view_dir=view_dir, extrude=True)
    arrows = [h for h in handles if h.kind == gumball.MOVE]
    own, on_target = 0, bool(arrows)
    for h in arrows:
        tip = ui._project_2d(region, rv3d, h.hot[0][1])
        got = choice(handles, region, rv3d, tip)
        scores = dict((id(x), d) for x, d in ui._gumball_native_scored(handles, region, rv3d, tip))
        # On the tip the arrow scores 0; whatever wins must score 0 too and come first.
        on_target = on_target and got is not None and scores[id(got)] <= 1e-9 and \
            handles.index(got) <= handles.index(h)
        own += got is h
    check(on_target and own >= 1, f"{name}: {own}/{len(arrows)} arrow tips pick their arrow; "
                                  "every tip picks the earliest zero-distance handle")
    far = choice(handles, region, rv3d, (2.0, 2.0))
    check(far is None, f"{name}: a cursor far from the widget picks nothing")

print("\n-- hand-made handles for the edge cases --")
# Orthographic: world x, y in [-100, 100] map to pixels [0, 200]; w = 1 - z/100, so
# a point at z >= 100 does not project.
rv3d = types.SimpleNamespace(perspective_matrix=Matrix(
    ((0.01, 0, 0, 0), (0, 0.01, 0, 0), (0, 0, 0.001, 0), (0, 0, -0.01, 1))))
region = types.SimpleNamespace(width=200, height=200, x=0, y=0)


def handle(kind, *hot):
    return gumball.Handle(kind, 0, list(hot), [list(pl) for pl in hot], (1, 1, 1, 1), kind)


def same(handles, mouse, want, label):
    ui._gumball_hot_pack = None
    got = choice(handles, region, rv3d, mouse)
    check(got is want, f"{label} (got {getattr(got, 'label', got)})")


gap = handle(gumball.MOVE, [(0, 0, 0), (25, 25, 200), (100, 0, 0)])
same([gap], (150.0, 103.0), gap, "a None gap is dropped and its neighbours joined")
empty = handle(gumball.ROTATE, [])
none = gumball.Handle(gumball.SCALE, 0, [], [], (1, 1, 1, 1), "no hot polylines")
single = handle(gumball.ORIGIN, [(0, 0, 0)])
line = handle(gumball.MOVE, [(-50, 0, 0), (50, 0, 0)])
same([empty, none, single, line], (100.0, 104.0), line,
     "an empty polyline, no polylines and a single point never win; the line does")
same([empty, single], (100.0, 100.0), None, "with only those, nothing is picked")
# menu radius 0.0625 * 80 px + 2 px margin = 7 px (capped at the general 11 px)
menu_tol = min(gumball.PROPORTIONS["menu_radius"] * gumball.DEFAULT_SIZE_PX
               + gumball.MENU_PICK_MARGIN_PX, gumball.PICK_TOLERANCE_PX)
menu = handle(gumball.MENU, [(-5, 0, 0), (5, 0, 0)])
arrow = handle(gumball.MOVE, [(-5, -9, 0), (5, -9, 0)])
same([menu, arrow], (100.0, 100.0 + menu_tol + 0.5), None,
     f"the menu ball is not picked beyond its own {menu_tol} px")
same([menu, arrow], (100.0, 100.0 - 1.0), menu, "the menu ball is picked within it")
same([menu, arrow], (100.0, 100.0 - menu_tol - 0.5), arrow,
     "a cursor past the menu tolerance falls through to the arrow inside 11 px")
first = handle(gumball.MOVE, [(-50, 0, 0), (50, 0, 0)])
second = handle(gumball.SCALE, [(-50, 0, 0), (50, 0, 0)])
same([first, second], (100.0, 105.0), first, "an exact tie goes to the earlier handle")
same([second, first], (100.0, 105.0), second, "and follows the order, not the kind")
edge = handle(gumball.MOVE, [(-50, 0, 0), (50, 0, 0)])
same([edge], (100.0, 100.0 + gumball.PICK_TOLERANCE_PX), edge,
     "a distance exactly equal to the tolerance is a hit")

print("\n-- no Python twin: a missing native query refuses by name --")
library = native_selection._require()[0]
saved_query = library.narwhal_gumball_polyline_distances_f64
try:
    del library.narwhal_gumball_polyline_distances_f64
    library.narwhal_gumball_polyline_distances_f64 = None
except Exception:  # noqa: BLE001
    pass
ui._gumball_hot_pack = None
try:
    refused = None
    try:
        choice([line], region, rv3d, (100.0, 104.0))
    except native_selection.SelectionCoreUnavailable as exc:
        refused = exc
    check(refused is not None, f"SelectionCoreUnavailable, not a Python pick ({refused})")
finally:
    library.narwhal_gumball_polyline_distances_f64 = saved_query
saved_lib, gumball._bound = gumball._bound, None
os.environ["NARWHAL_UI_CORE_LIBRARY"], saved_env = "/nonexistent/libnarwhal_ui_core.so", os.environ.get("NARWHAL_UI_CORE_LIBRARY")
from narwhal3d import native_textfield  # noqa: E402
saved_loaded, native_textfield._loaded_library = native_textfield._loaded_library, None
try:
    refused = None
    try:
        gumball.build((0, 0, 0), Plane(), 60.0)
    except gumball.GumballNativeError as exc:
        refused = exc
    check(refused is not None, f"GumballNativeError without ui_core ({refused})")
finally:
    native_textfield._loaded_library, gumball._bound = saved_loaded, saved_lib
    if saved_env is None:
        os.environ.pop("NARWHAL_UI_CORE_LIBRARY")
    else:
        os.environ["NARWHAL_UI_CORE_LIBRARY"] = saved_env

print("\n-- build_cached --")
rv3d, region, view_dir = perspective((300.0, -400.0, 250.0))
a = gumball.build_cached((0, 0, 0), Plane(), 60.0, view_dir=view_dir, extrude=True)
check(gumball.build_cached((0, 0, 0), Plane(), 60.0, view_dir=view_dir, extrude=True) is a,
      "identical inputs return the same handle list")
fresh = gumball.build((0, 0, 0), Plane(), 60.0, view_dir=view_dir, extrude=True)
check([(h.kind, h.axis, h.hot, h.polylines) for h in a]
      == [(h.kind, h.axis, h.hot, h.polylines) for h in fresh], "and it equals a fresh build")
changed = {
    "origin": gumball.build_cached((1, 0, 0), Plane(), 60.0, view_dir=view_dir, extrude=True),
    "size": gumball.build_cached((0, 0, 0), Plane(), 61.0, view_dir=view_dir, extrude=True),
    "view": gumball.build_cached((0, 0, 0), Plane(), 60.0, view_dir=(0, 0, -1), extrude=True),
    "extrude": gumball.build_cached((0, 0, 0), Plane(), 60.0, view_dir=view_dir, extrude=False),
}
tilted = Plane()
tilted.xaxis = (0.0, 1.0, 0.0)
tilted.yaxis = (-1.0, 0.0, 0.0)
changed["plane"] = gumball.build_cached((0, 0, 0), tilted, 60.0, view_dir=view_dir, extrude=True)
saved = gumball.PROPORTIONS["menu_radius"]
gumball.PROPORTIONS["menu_radius"] = saved * 2
try:
    changed["proportions"] = gumball.build_cached((0, 0, 0), Plane(), 60.0, view_dir=view_dir,
                                                  extrude=True)
finally:
    gumball.PROPORTIONS["menu_radius"] = saved
check(all(v is not a for v in changed.values()),
      f"every input is part of the key ({[k for k, v in changed.items() if v is a]} reused)")
check(len(gumball._build_cache) <= gumball._BUILD_CACHE_SIZE, "the cache stays bounded")


failed = [label for ok, label in checks if not ok]
print(f"\n{len(checks) - len(failed)}/{len(checks)} checks passed")
sys.exit(1 if failed else 0)
