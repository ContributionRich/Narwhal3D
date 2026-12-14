"""First move of a grip drag: latency budget on a document with large exact masters (#160).

Owner report #160: "moving the point on the currently selected curve is slow" -- one curve
selected (its grips show automatically), then a point is clicked and dragged. MEASURED on the
reported 133-object file: steady moves take ~20 ms, but the FIRST move of every drag froze
for 0.5-0.8 s. That move opens the drag's Undo record, and `model.snapshot()` observes the
whole document natively three times (capture, apply witness, post-publish check). Each
observation is a 19.96 MB serialization, ~74 % of it the `Narwhal3D:Recipe` strings of
`native_master` solids (OCCT BinTools as base64, written as UTF-16).

All three witnesses stay (owner rule). The fix belongs in the native observer. This suite
fails until a first move fits the budget on a document of the same size: real exact
`native_master` solids until one observation is at least the reported file's 19.96 MB, plus one NURBS
curve whose grip is dragged through the production path (`ui.move_control_points` inside the drag's Undo
record, as `_cp_drag_begin` opens it). DERIVED: the fixture's bytes are ~1 MB display proxy +
~0.58 MB recipe per solid (about a third recipe, the reported file's is three quarters). A proxy
does not shrink with the profile's pole count, so the reported ratio is not reachable this way.

Budgets are OURS: first move <= 150 ms (one frame-scale hitch, not a freeze); later moves
<= 40 ms. MEASURED on the reported file before any observer speedup: first move ~575 ms headless.

Python is required: it drives Blender, rhino3dm and the qualified observer the way the app
does. No geometry is computed here beyond building the exact OCCT fixture.
  tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
      --python spike/test_grip_drag_first_move.py
"""
import os
import sys
import time

import bpy  # noqa: F401  (Blender host required)
import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import bridge, kernel, ui  # noqa: E402
from narwhal3d.kernel import occt_backend as occt  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state  # noqa: E402

FIRST_MOVE_BUDGET_MS = 150.0     # OURS
LATER_MOVE_BUDGET_MS = 40.0      # OURS
OWNER_OBSERVATION_BYTES = 19_964_242   # MEASURED: 0160.3dm, one native observation (before)
OWNER_EXACT_PAYLOAD_CHARS = 7_379_519  # MEASURED: 0160.3dm, embedded native_master base64
failures = []


def check(ok, label, detail=""):
    print(("  ok   " if ok else "  FAIL ") + label + ("" if ok else f" ({detail})"))
    if not ok:
        failures.append(label)


def dense_solid(n=12000):
    """An exact capped solid: a closed cubic profile with `n` control points, extruded
    in OCCT (`bridge.extrude_curve`), re-recorded as a `native_master` recipe like the
    reported file's imported/edited solids. Real OCCT BinTools data, sized by the pole count."""
    import math

    pts = [(10.0 * math.cos(2 * math.pi * i / n), 10.0 * math.sin(2 * math.pi * i / n), 0.0)
           for i in range(n)]
    profile = bridge.make_polyline(pts, degree=3, closed=True)
    shape = kernel.master_of(bridge.extrude_curve(profile, 2.0, direction=(0.0, 0.0, 1.0)))
    return bridge.occt_backed(shape, occt.native_master_recipe(shape))


def observation_bytes(model):
    return len(model._object_registry.observer.observe(model.file))


print("-- fixture: exact native_master solids sized like the reported document --")
app_state.set_model(NarwhalModel())
ctx = app_state.ctx
solid = dense_solid()
check(kernel.master_of(solid) is not None and kernel.recipe_of(solid) is not None,
      "the fixture solid is exact: a registered master and a recipe")
model = app_state.model
count = 0
# Sized by EXACT PAYLOAD, not by observation bytes: the reported file holds 7,379,519
# chars of embedded native_master base64 (MEASURED), and how many bytes one observation
# spends on it is exactly what the native_master_ref fix changes.
per_solid = len(occt.native_master_recipe(kernel.master_of(solid))["data"])
while count * per_solid < OWNER_EXACT_PAYLOAD_CHARS:
    # exact rigid copies (OCCT transform; the display mesh is carried, not re-meshed)
    model.add_object(bridge.transform_geometry(
        solid.Duplicate(), bridge.translation_xform((25.0 * count, 0.0, 0.0))), "Solid")
    count += 1
total = observation_bytes(model)
check(count * per_solid >= OWNER_EXACT_PAYLOAD_CHARS,
      "the exact masters hold at least the reported file's payload", count * per_solid)
recipe_chars = sum(len(o.Geometry.GetUserString(kernel.RECIPE_KEY) or "")
                   for o in model.file.Objects)
check(recipe_chars < 4096 * count,
      "the recipes reference their masters' bytes instead of embedding them", recipe_chars)
curve = r3.NurbsCurve.Create(False, 3, [r3.Point3d(x, (x * x) % 3, 0) for x in range(8)])
cname = ctx.add_geometry(curve, "Curve")[1]
ctx.select_by_names([cname])
app_state.model.snapshot()          # the idle Undo base the app takes after Open
ctx.undo.clear()
print(f"  {count} exact solids, observation {total} bytes, curve {cname}")

print("\n-- dragging one grip: the first move opens the Undo record --")
ui._selected_cps.clear()
ui._selected_cps.add((cname, 3))
ctx.begin_undo("Drag control point")
times = []
try:
    for _ in range(6):
        start = time.perf_counter()
        moved = ui.move_control_points((0.05, 0.02, 0.0))
        times.append((time.perf_counter() - start) * 1000.0)
        check(moved == 1, "the grip moved", moved)
finally:
    ctx.end_undo()
print("  move ms:", [round(t, 1) for t in times])
check(times[0] <= FIRST_MOVE_BUDGET_MS,
      f"the first move fits {FIRST_MOVE_BUDGET_MS:g} ms (Undo capture included)", f"{times[0]:.0f} ms")
check(max(times[1:]) <= LATER_MOVE_BUDGET_MS,
      f"later moves fit {LATER_MOVE_BUDGET_MS:g} ms", f"{max(times[1:]):.0f} ms")
check(ctx.undo.undo_names() == ["Drag control point"], "the drag is one Undo step",
      ctx.undo.undo_names())
moved_to = ctx.geom_by_name(cname).Points[3]
check(abs(moved_to.X - (3 + 0.3)) < 1e-9 and abs(moved_to.Y - (0 + 0.12)) < 1e-9,
      "the grip ends exactly where six moves put it", (moved_to.X, moved_to.Y))
ctx.undo_last()
back = ctx.geom_by_name(cname).Points[3]
check(abs(back.X - 3) < 1e-12 and abs(back.Y) < 1e-12, "one Undo puts the grip back", (back.X, back.Y))

ui._selected_cps.clear()
print()
if failures:
    print(f"FAIL: {len(failures)} check(s): {failures}")
    sys.exit(1)
print("PASS: the first grip-drag move fits its budget on a large exact document")
