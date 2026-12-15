"""A Gumball / grip drag repaints only the 3D panes, and grip moves keep the name index.

User report: "lines/curves slow down when moving their points around with the gumball".
MEASURED (a reported 113-object file, four panes, real simulated mouse events): 86 ms per
drag event. Each event repainted both dock bands (~36 ms: Layers panel, toolbars) and
rebuilt the name -> object index once per pane because the in-place grip counter was in
its key (~5 ms). After: 52 ms per event. The bands repaint once when the drag ends.

Run in Blender: tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
    --python spike/test_drag_redraw_scope.py
Python is required: it drives the Blender-side redraw orchestration under test.
"""
import os
import sys
from unittest.mock import patch

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from narwhal3d import bridge, ui  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state  # noqa: E402

failures = []


def check(ok, label, detail=""):
    print(("  ok   " if ok else "  FAIL ") + label + ("" if ok else f" ({detail})"))
    if not ok:
        failures.append(label)


class Area:
    def __init__(self, kind, width, height):
        self.type, self.width, self.height = kind, width, height


pane, band, cmdbar = Area("VIEW_3D", 800, 600), Area("INFO", 200, 900), Area("INFO", 1900, 90)
areas = [pane, band, cmdbar]

ui._gumball_drag = ui._cp_drag = None
check(ui._redraw_targets(areas) == [pane, band], "idle: panes and dock bands repaint")
ui._gumball_drag = {}
check(ui._redraw_targets(areas) == [pane], "Gumball drag: only the panes repaint")
ui._gumball_drag, ui._cp_drag = None, {}
check(ui._redraw_targets(areas) == [pane], "grip drag: only the panes repaint")
ui._cp_drag = None

# every drag end repaints (bands included) after clearing its state
app_state.set_model(NarwhalModel())
seen = []
with patch.object(ui, "_tag_redraw_viewports",
                  lambda: seen.append(ui._drag_in_progress())):
    ui._cp_drag = {"moved": 0, "last": (0, 0, 0), "pane": None}
    app_state.ctx.begin_undo("Drag control point")
    ui._cp_drag_end()
    check(seen[:1] == [False], "grip drag end repaints with the drag cleared", seen)
    seen.clear()
    ui._gumball_drag = {}
    app_state.ctx.begin_undo("Gumball")
    try:
        ui._cancel_gumball_extrude()
    except Exception:  # noqa: BLE001 -- headless: later cursor/snap clean-up
        pass
    check(seen[:1] == [False], "Gumball cancel repaints with the drag cleared", seen)
ui._gumball_drag = ui._cp_drag = None

# an in-place grip edit does not rebuild the name -> object index
ctx = app_state.ctx
_, name = ctx.add_geometry(bridge.make_circle((0, 0, 0), 3), "Circle")
ui._document_object(name)
builds = ui._document_object_cache["builds"]
ui._bump_cp_version()
check(ui._document_object(name) is not None
      and ui._document_object_cache["builds"] == builds,
      "a grip move keeps the name index", ui._document_object_cache["builds"] - builds)
ctx.add_geometry(bridge.make_circle((9, 0, 0), 1), "Circle")
ui._document_object(name)
check(ui._document_object_cache["builds"] == builds + 1,
      "adding an object still rebuilds the name index")

print("FAILED: " + ", ".join(failures) if failures else "all drag redraw scope checks passed")
sys.exit(1 if failures else 0)
