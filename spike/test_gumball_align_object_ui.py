"""Gumball Align-to-Object through the production UI (PR #272 integration).

Runs under Blender because `ui.set_gumball_alignment` and `ui.gumball_frame` read the
live selection and document. Covers what the pure suite cannot:
* a rotated box gives the widget the box's own frame;
* a selection Object cannot align (two objects) is refused when choosing the alignment,
  and with Object already active the widget stays drawn in the CPlane and says so once
  (it must never vanish, which would take Move/Rotate away);
* the per-object frame is resolved once per selection, not on every redraw.
"""
from __future__ import annotations

import math
import os
import sys

import bpy

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from narwhal3d import bridge, cplane, native_gumball_frame, ui  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state  # noqa: E402

checks = 0
failures = []


def check(condition, label, detail=""):
    global checks
    checks += 1
    if condition:
        print(f"  ok   {label}")
    else:
        failures.append(label)
        print(f"  FAIL {label}" + (f" ({detail})" if detail else ""))


def close(a, b, tol=1e-9):
    return all(abs(x - y) <= tol for x, y in zip(a, b))


def reset():
    for ob in list(bpy.data.objects):
        bpy.data.objects.remove(ob, do_unlink=True)
    app_state.set_model(NarwhalModel())
    ui.invalidate_snap_cache()
    return app_state.ctx


logged = []
_real_log = app_state.log


def _log(message, *args, **kwargs):
    logged.append(str(message))
    return _real_log(message, *args, **kwargs)


app_state.log = _log
calls = [0]
_real_frame = native_gumball_frame.object_frame_for_geometry


def _counted(*args, **kwargs):
    calls[0] += 1
    return _real_frame(*args, **kwargs)


native_gumball_frame.object_frame_for_geometry = _counted

try:
    ctx = reset()
    ui.set_gumball(True)
    check(ui.set_gumball_alignment("CPlane") == "CPlane", "start in CPlane alignment")
    box = bridge.make_box((0.0, 0.0, 0.0), (4.0, 2.0, 0.0), 3.0)
    angle = math.radians(30.0)
    import rhino3dm as r3
    box = bridge.transform_geometry(box, r3.Transform.Rotation(angle, r3.Vector3d(0, 0, 1),
                                                               r3.Point3d(0, 0, 0)))
    box_name = ctx.add_geometry(box, "Box")[1]
    circle_name = ctx.add_geometry(bridge.make_circle((20.0, 0.0, 0.0), 2.0), "Circle")[1]

    print("-- one rotated box: the widget takes the box's own frame --")
    ctx.select_by_names([box_name])
    check(ui.set_gumball_alignment("Object") == "Object", "Object alignment accepted for a box")
    frame = ui.gumball_frame()
    check(frame is not None, "widget drawn for the box")
    want_x = (math.cos(angle), math.sin(angle), 0.0)
    if frame is not None:
        xaxis = tuple(frame[1].xaxis)
        check(close(xaxis, want_x, 1e-6) or close(xaxis, tuple(-c for c in want_x), 1e-6)
              or close(xaxis, (-math.sin(angle), math.cos(angle), 0.0), 1e-6)
              or close(xaxis, (math.sin(angle), -math.cos(angle), 0.0), 1e-6),
              "widget X follows the box's 30 degree rotation, not the CPlane", str(xaxis))
        check(not close(xaxis, (1.0, 0.0, 0.0), 1e-6), "widget is not the CPlane frame")

    print("-- frame resolved once per selection, not per redraw --")
    calls[0] = 0
    for _ in range(6):
        ui.gumball_frame()
    check(calls[0] == 0, "repeat redraws reuse the cached object frame", str(calls[0]))
    ctx.select_by_names([circle_name])
    ui.gumball_frame()
    ui.gumball_frame()
    check(calls[0] == 1, "a new selection resolves its frame exactly once", str(calls[0]))

    print("-- Object active, then a selection it cannot align: CPlane widget, said once --")
    ctx.select_by_names([box_name, circle_name])
    logged.clear()
    frames = [ui.gumball_frame() for _ in range(3)]
    check(all(f is not None for f in frames), "widget never vanishes for an unalignable selection")
    if frames[0] is not None:
        cp = cplane.WORLD_TOP
        check(close(tuple(frames[0][1].xaxis), tuple(cp.xaxis))
              and close(tuple(frames[0][1].yaxis), tuple(cp.yaxis)),
              "fallback frame is the CPlane")
    notes = [m for m in logged if "Align to Object" in m]
    check(len(notes) == 1 and "uses the CPlane instead" in notes[0],
          "the fallback is reported once and names the CPlane", repr(notes))
    check(ui.gumball_alignment() == "Object", "alignment setting itself is unchanged")

    print("-- choosing Object for a selection it cannot align is refused by name --")
    check(ui.set_gumball_alignment("CPlane") == "CPlane", "back to CPlane")
    check(ui.set_gumball_alignment("Object") is None, "Object refused for two selected objects")
    check(ui.gumball_alignment() == "CPlane", "refusal leaves CPlane in force")
    check(bool(ui.gumball_alignment_refusal("Object")), "refusal reason is available",
          repr(ui.gumball_alignment_refusal("Object")))
finally:
    native_gumball_frame.object_frame_for_geometry = _real_frame
    app_state.log = _real_log

print(f"\n{checks} checks, {len(failures)} failures.")
if failures:
    raise SystemExit("GUMBALL ALIGN OBJECT UI TESTS FAILED: " + "; ".join(failures))
print("GUMBALL ALIGN OBJECT UI TESTS PASSED")
