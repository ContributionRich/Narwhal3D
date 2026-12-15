"""A control-point drag reads a joined curve's grips once per drag, and checks layers once.

User report: "dragging a curve's control point with the gumball is
critically slow". MEASURED (py-spy of the a live drag, 3138 samples): every mouse
event re-parsed EVERY segment of the dragged PolyCurve two or three times (grip test,
edit, markers) and re-read every layer's On/Lock several times (`apply_layer_state`'s
early-out key, ~17 % of the drag). Headless, a 108-segment closed PolyCurve went from
18.3 to 6.5 ms per event (a 133-object file, headless).

Run in Blender: tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
    --python spike/test_drag_grip_cache.py
Python is required: it drives the Blender-side drag orchestration under test.
"""
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
import rhino3dm as r3  # noqa: E402

from narwhal3d import bridge, gumball, ui  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402
from narwhal3d.state import app_state  # noqa: E402

failures = []


def check(ok, label, detail=""):
    print(("  ok   " if ok else "  FAIL ") + label + ("" if ok else f" ({detail})"))
    if not ok:
        failures.append(label)


class Counter:
    def __init__(self, owner, attr):
        self.owner, self.attr, self.calls = owner, attr, 0
        self.real = getattr(owner, attr)

    def __enter__(self):
        def counted(*a, **k):
            self.calls += 1
            return self.real(*a, **k)
        setattr(self.owner, self.attr, counted)
        return self

    def __exit__(self, *exc):
        setattr(self.owner, self.attr, self.real)


def joined_curve(n):
    """A closed PolyCurve of `n` cubic NURBS segments around a circle."""
    import math
    pc = r3.PolyCurve()
    pts = [(10 * math.cos(2 * math.pi * i / n), 10 * math.sin(2 * math.pi * i / n), 0.0)
           for i in range(n)]
    for i in range(n):
        a, b = pts[i], pts[(i + 1) % n]
        mid = [r3.Point3d(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, 0.0)
               for t in (0.0, 1 / 3, 2 / 3, 1.0)]
        pc.Append(r3.NurbsCurve.CreateControlPointCurve(mid, 3))
    return pc


def drag_state(name):
    return {"kind": gumball.MOVE, "mode": gumball.MOVE, "axis": 0, "key": "m0",
            "label": "Move", "origin": (0, 0, 0), "plane": None, "size": 10.0,
            "pane": None, "mouse0": (0, 0), "total": 0.0, "exclude": (name,),
            "brep_part": None, "extrude": None, "brep_vec": (0.0, 0.0, 0.0),
            "brep_geom": None, "axis_dir": (1.0, 0.0, 0.0), "last": 0.0,
            "widget_shift": gumball.ZERO_OFFSET}


SEGMENTS, EVENTS, STEP = 24, 10, 0.25

app_state.set_model(NarwhalModel())
ctx = app_state.ctx
_, name = ctx.add_geometry(joined_curve(SEGMENTS), "Curve")
ctx.select_by_names([name])
ui.set_points_on([name])
before = bridge.control_points(ctx.geom_by_name(name))
seam = 0                                     # the closed curve's seam: first AND last leaf
ui._selected_cps.clear()
ui._selected_cps.add((name, seam))
check(ui.gumball_targets_control_points(), "the Gumball targets the seam grip")

print("-- a Gumball drag of one grip reads the joined curve once --")
ctx.undo.clear()
ui._gumball_drag = drag_state(name)
ctx.begin_undo("Gumball Move")
step = bridge.translation_xform((STEP, 0.0, 0.0))
with Counter(bridge, "_polycurve_leaves") as leaves, \
        Counter(ui, "_apply_layer_state_pass") as layer_pass:
    for _ in range(EVENTS):
        check(ui._gumball_apply(step), "the event moved the grip")
        ui._tag_redraw_viewports()
        ui.gumball_targets_control_points()
check(leaves.calls <= 1, "the grip table is read at most once for the whole drag",
      leaves.calls)
check(layer_pass.calls <= 1, "layer On/Lock is checked once per drag", layer_pass.calls)
ui._gumball_end()
check(ui._gumball_drag is None, "the drag ended")

geom = ctx.geom_by_name(name)
after = bridge.control_points(geom)
want = [(p[0] + EVENTS * STEP, p[1], p[2]) if i == seam else p for i, p in enumerate(before)]
fresh = bridge._polycurve_table_read(geom)
fresh_points = [fresh[2][k][j] for (k, j), *_r in fresh[1]]
check(len(after) == len(before)
      and max(max(abs(a - b) for a, b in zip(p, q)) for p, q in zip(after, want)) < 1e-9,
      "exactly the seam grip moved, by the full drag", (len(after), len(before)))
check(fresh_points == after, "the grips read fresh from the document match")
check(bool(geom.IsClosed), "the closed curve stayed closed (both seam ends moved)")
check(ctx.undo.undo_names() == ["Gumball Move"], "one Undo step", ctx.undo.undo_names())

print("-- nothing cached outlives the drag --")
leaf0 = bridge._polycurve_leaves(geom)[1]
p0 = bridge._leaf_points(leaf0)[1]
gi = next(i for i, g in enumerate(bridge._polycurve_table_read(geom)[1]) if (1, 1) in g)
bridge._set_leaf_point(leaf0, 1, p0[0], p0[1] + 3.0, p0[2])  # an edit outside any drag
check(bridge.control_points(geom)[gi][1] == p0[1] + 3.0,
      "after the drag, grips are read from the document", bridge.control_points(geom)[gi])
token = object()
with bridge.grip_table_scope(token):
    bridge.control_points(geom)
bridge._set_leaf_point(leaf0, 1, p0[0], p0[1] + 5.0, p0[2])
with bridge.grip_table_scope(object()):           # a NEW drag starts empty
    check(bridge.control_points(geom)[gi][1] == p0[1] + 5.0,
          "a new drag does not reuse the previous drag's table")

print("-- a layer switched off after the drag still hides its objects --")
calls = []
real = ui._apply_layer_state_pass
ui._apply_layer_state_pass = lambda: calls.append(1) or real()
try:
    ui.apply_layer_state()
    check(calls == [1], "outside a drag every call runs the layer check", calls)
finally:
    ui._apply_layer_state_pass = real

print("-- the Gumball widget is its shape moved to the origin, exactly as built there --")


class _Plane:
    def __init__(self, x, y, z):
        self.xaxis, self.yaxis, self.zaxis = x, y, z


def _flat(handles):
    out = []
    for h in handles:
        out.append((h.kind, h.axis, h.color, h.label))
        for group in (h.polylines, h.hot):
            out.extend(p for pl in group for p in pl)
        for t in h.solids:
            out.extend(t)
    return out


import math  # noqa: E402
c, s_ = math.cos(0.4), math.sin(0.4)
worst, same = 0.0, True
for plane in (_Plane((1, 0, 0), (0, 1, 0), (0, 0, 1)), _Plane((c, s_, 0), (-s_, c, 0), (0, 0, 1))):
    for origin in ((0.0, 0.0, 0.0), (12.5, -3.25, 7.0), (-1e3, 250.125, 0.5)):
        for view in (None, (0.0, 0.0, -1.0), (0.3, -0.5, -0.81)):
            got = _flat(gumball.build_cached(origin, plane, 37.0, view_dir=view, extrude=True))
            want = _flat(gumball.build(origin, plane, 37.0, view_dir=view, extrude=True))
            if len(got) != len(want):
                same = False
                continue
            for a_, b_ in zip(got, want):
                if isinstance(a_, tuple) and a_ and isinstance(a_[0], float):
                    worst = max(worst, max(abs(u - v) for u, v in zip(a_, b_)))
                elif a_ != b_:
                    same = False
check(same and worst < 1e-9, "a cached widget matches a fresh build at every origin",
      (same, worst))

print("-- queued drag moves are applied once, at the latest position --")
from types import SimpleNamespace  # noqa: E402
from narwhal3d import shell_input  # noqa: E402


def mouse(kind, x, y=0, value="NOTHING"):
    return SimpleNamespace(type=kind, value=value, mouse_x=x, mouse_y=y, shift=False,
                           ctrl=False, alt=False, oskey=False, is_repeat=False,
                           ascii="", unicode="", mouse_prev_x=x, mouse_prev_y=y)


def stages_for(ev):
    return shell_input.plan(ev, ui._modal_owner_bits(), ui._console_bits(app_state))


seen = []
real_update = ui._gumball_update
ui._gumball_update = lambda x, y, shift_held=None: seen.append((x, y)) or True
ui._gumball_drag = drag_state(name)
ui._drag_pending.clear()
try:
    first = mouse("MOUSEMOVE", 101)
    check(ui._drag_move_coalesced(first, None, stages_for(first)),
          "a drag move is stored, not applied", seen)
    for x in (102, 103, 104):
        check(ui._drag_move_coalesced(mouse("MOUSEMOVE", x), None), "later moves fold in")
    check(seen == [], "nothing applied before the flush", seen)
    ui._drag_flush_pending()
    check(seen == [(104, 0)], "the flush applies ONLY the latest position", seen)
    ui._drag_move_coalesced(mouse("MOUSEMOVE", 110), None, stages_for(mouse("MOUSEMOVE", 110)))
    release = mouse("LEFTMOUSE", 110, value="RELEASE")
    check(not ui._drag_move_coalesced(release, None), "a release is never folded")
    ui._drag_flush_pending()   # what modal does before handling any other event
    check(seen[-1] == (110, 0) and not ui._drag_pending,
          "the release sees the final position applied", seen)
    ui._gumball_drag = None
    idle = mouse("MOUSEMOVE", 120)
    check(not ui._drag_move_coalesced(idle, None, stages_for(idle)),
          "outside a drag moves are not touched")
finally:
    ui._gumball_update = real_update
    ui._gumball_drag = None
    ui._drag_pending.clear()

print("-- finishing a big draw list copies bytes, not a list of ints --")
import time  # noqa: E402
import numpy as np  # noqa: E402
from narwhal3d import native_painter  # noqa: E402

verts = np.zeros((7200, 6), dtype=np.float32)   # ~ one pane's grip markers (172 KB)
verts[:, 0] = np.arange(7200)
best, data = 1e9, None
for _ in range(5):
    rec = native_painter.Recorder((800, 600), 0)
    rec.projected(False, np.eye(4), verts, (1, 0, 0, 1), 0.0, 0.0)
    t = time.perf_counter()
    data = rec.finish()
    best = min(best, time.perf_counter() - t)
check(data is not None and len(data) > 170000 and bytes(data[-4:]) == verts.tobytes()[-4:],
      "the encoded list carries the vertices", None if data is None else len(data))
check(best < 0.0015, "finishing a 172 KB list takes well under the old ~4 ms",
      f"{best * 1000:.2f} ms")

print("FAILED: " + ", ".join(failures) if failures else "all drag grip cache checks passed")
sys.exit(1 if failures else 0)
