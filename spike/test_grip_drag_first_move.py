"""First move of a grip drag: latency budget on a document with large exact masters (#160).

Owner report #160: "moving the point on the currently selected curve is slow" -- one curve
selected (its grips show automatically), then a point is clicked and dragged. MEASURED on the
reported 133-object file: steady moves take ~20 ms, but the FIRST move of every drag froze
for 0.5-0.8 s. That move opens the drag's Undo record, and `model.snapshot()` observes the
whole document natively three times (capture, apply witness, post-publish check). Each
observation is a 19.96 MB serialization, ~74 % of it the `Narwhal3D:Recipe` strings of
`native_master` solids (OCCT BinTools as base64, written as UTF-16).

All three witnesses stay (owner rule). native_master_ref took the masters' bytes out of the
recipes (that file now serializes 8,026,889 witness bytes, MEASURED), and compact NWWIT01
observation hashes them natively instead of handing them to Rust. This suite fixes the
budget on a document of that size: exact solids (a 3000-pole extruded profile, ~16 s to
build, re-recorded as `native_master` like the reported file's solids) until the document
serializes at least those bytes, plus one NURBS curve whose grip is dragged through the
production path (`ui.move_control_points` inside the drag's Undo record, as
`_cp_drag_begin` opens it). MEASURED: a 12000-pole profile took ~4 min per solid, which
is why an earlier version of this fixture ran past a 900 s harness timeout.

Budgets are OURS: first move <= 150 ms (one frame-scale hitch, not a freeze); later moves
<= 40 ms. MEASURED: ~575 ms before native_master_ref; 62 ms with it, compact NWWIT01 and EXACT
document proxies (the openNURBS brep_writer helper, mandatory in gate runs). Without the helper
every solid is a triangulated proxy (190-212 ms), so the fixture asserts its proxies are exact.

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

FIRST_MOVE_BUDGET_MS = 150.0     # OURS (MEASURED 62 ms with exact proxies)
LATER_MOVE_BUDGET_MS = 40.0      # OURS
OWNER_WITNESS_BYTES = 8_026_889       # MEASURED: 0160.3dm serialized, with native_master_ref
failures = []


def check(ok, label, detail=""):
    print(("  ok   " if ok else "  FAIL ") + label + ("" if ok else f" ({detail})"))
    if not ok:
        failures.append(label)


def dense_solid(n=3000):
    """An exact capped solid: a closed cubic profile with `n` control points, extruded
    in OCCT (`bridge.extrude_curve`), re-recorded as a `native_master` recipe like the
    reported file's imported/edited solids. Real OCCT BinTools data, sized by the pole count."""
    import math

    pts = [(10.0 * math.cos(2 * math.pi * i / n), 10.0 * math.sin(2 * math.pi * i / n), 0.0)
           for i in range(n)]
    profile = bridge.make_polyline(pts, degree=3, closed=True)
    shape = kernel.master_of(bridge.extrude_curve(profile, 2.0, direction=(0.0, 0.0, 1.0)))
    return bridge.occt_backed(shape, occt.native_master_recipe(shape))


def witness_bytes(model):
    """Serialized document bytes one observation covers: NWOBS01 carries them, NWWIT01
    carries their lengths (u64 geometry + attributes per row) and their SHA256."""
    import struct

    data = model._object_registry.observer.observe(model.file)
    if data[:8] != b"NWWIT01\0":
        return len(data)
    count, = struct.unpack_from("<I", data, 16)
    offset, total = 20, 0
    for _ in range(count):
        offset += 36
        length, = struct.unpack_from("<I", data, offset)
        offset += 4 + length
        geometry, attributes = struct.unpack_from("<QQ", data, offset)
        total += geometry + attributes
        offset += 16 + 32
    return total


sys.stdout.reconfigure(line_buffering=True)   # progress is visible under a harness
print("-- fixture: exact native_master solids sized like the reported document --")
app_state.set_model(NarwhalModel())
ctx = app_state.ctx
solid = dense_solid()
check(kernel.master_of(solid) is not None and kernel.recipe_of(solid) is not None,
      "the fixture solid is exact: a registered master and a recipe")
model = app_state.model
count = 0
while witness_bytes(model) < OWNER_WITNESS_BYTES:
    # exact rigid copies (OCCT transform; the display mesh is carried, not re-meshed)
    model.add_object(bridge.transform_geometry(
        solid.Duplicate(), bridge.translation_xform((25.0 * count, 0.0, 0.0))), "Solid")
    count += 1
total = witness_bytes(model)
check(total >= OWNER_WITNESS_BYTES, "the document serializes at least the reported file's bytes", total)
forms = {o.Geometry.GetUserString(kernel.DOCUMENT_FORM_KEY) for o in model.file.Objects}
check(forms == {"exact"}, "every fixture solid's document proxy is the exact polysurface, not triangles",
      sorted(map(str, forms)))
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
