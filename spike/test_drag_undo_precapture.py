"""A drag's Undo "before" snapshot is taken at idle and reused only while provably current.

User report: the first move of a grip drag stalls. MEASURED (0160.3dm, Curve740
grip 5): first move ~600 ms, later moves ~35 ms; ~470 ms of it was the drag's first
`note_change` -- three verified native observations (~127 ms each) plus the
registry capture of `model.snapshot()`. `NarwhalModel.precapture_snapshot` takes that
same verified snapshot in idle time; `take_precaptured` hands it to `note_change`
only if the document provably has not changed since, otherwise the fresh path runs.

Run in Blender: tools/blender-patched/blender -b --factory-startup --python-exit-code 1 \
    --python spike/test_drag_undo_precapture.py
Python is required: it drives the Blender-side drag orchestration and Undo host glue.
"""
import math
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


def curve(n=12, r=10.0, z=0.0):
    pts = [r3.Point3d(r * math.cos(2 * math.pi * i / n), r * math.sin(2 * math.pi * i / n), z)
           for i in range(n)]
    return r3.NurbsCurve.CreateControlPointCurve(pts, 3)


def close(a, b):
    return len(a) == len(b) and max(max(abs(u - v) for u, v in zip(p, q))
                                    for p, q in zip(a, b)) < 1e-9


def drag_state(name):
    return {"kind": gumball.MOVE, "mode": gumball.MOVE, "axis": 0, "key": "m0",
            "label": "Move", "origin": (0, 0, 0), "plane": None, "size": 10.0,
            "pane": None, "mouse0": (0, 0), "total": 0.0, "exclude": (name,),
            "brep_part": None, "extrude": None, "brep_vec": (0.0, 0.0, 0.0),
            "brep_geom": None, "axis_dir": (1.0, 0.0, 0.0), "last": 0.0,
            "widget_shift": gumball.ZERO_OFFSET}


class Observes:
    """Counts the native observer's full-document observations."""

    def __init__(self, model):
        self.obs = model._object_registry.observer
        self.calls = 0

    def __enter__(self):
        real = self.obs.observe

        def counted(*a, **k):
            self.calls += 1
            return real(*a, **k)
        self.obs.observe = counted
        return self

    def __exit__(self, *exc):
        del self.obs.observe


app_state.set_model(NarwhalModel())
ctx, model = app_state.ctx, app_state.model
_, name = ctx.add_geometry(curve(), "Curve")
_, other = ctx.add_geometry(curve(r=4.0, z=2.0), "Curve")
ctx.select_by_names([name])
ui.set_points_on([name])
GRIP, EVENTS, STEP = 3, 6, 0.5


def drag(label):
    """One Gumball grip drag of EVENTS steps; returns the observations its FIRST event made."""
    ui._selected_cps.clear()
    ui._selected_cps.add((name, GRIP))
    ui._gumball_drag = drag_state(name)
    ctx.begin_undo(label)
    step = bridge.translation_xform((STEP, 0.0, 0.0))
    with Observes(model) as first:
        check(ui._gumball_apply(step), f"{label}: the first event moved the grip")
    for _ in range(EVENTS - 1):
        ui._gumball_apply(step)
    ui._gumball_end()
    return first.calls


print("-- a pre-captured drag's first event makes no document observation --")
ctx.undo.clear()
before = bridge.control_points(ctx.geom_by_name(name))
check(model.precapture_snapshot(ui._doc_key), "idle pre-capture taken")
check(model.precaptured_key() == ui._doc_key(), "held at the current document state")
first = drag("Pre-captured Move")
check(first == 0, "the first event reused the pre-capture (no observe)", first)
check(model.precaptured_key() is None, "the pre-capture was consumed")
after = bridge.control_points(ctx.geom_by_name(name))
want = [(p[0] + EVENTS * STEP, p[1], p[2]) if i == GRIP else p for i, p in enumerate(before)]
check(close(after, want), "exactly the grip moved, by the full drag", (after[GRIP], want[GRIP]))
check(ctx.undo.undo_names() == ["Pre-captured Move"], "one Undo step", ctx.undo.undo_names())

print("-- Undo after a pre-captured drag restores exactly --")
check(ctx.undo_last() == "Pre-captured Move", "Undo ran")
check(bridge.control_points(ctx.geom_by_name(name)) == before, "Undo restored every grip exactly",
      bridge.control_points(ctx.geom_by_name(name)))
check(len(model.file.Objects) == 2, "Undo kept both objects", len(model.file.Objects))
check(ctx.redo_last() == "Pre-captured Move", "Redo ran")
check(bridge.control_points(ctx.geom_by_name(name)) == after, "Redo re-applied the drag exactly")

print("-- a document edit after the pre-capture makes it stale: the fresh path runs --")
ctx.undo.clear()
check(model.precapture_snapshot(ui._doc_key), "idle pre-capture taken again")
count = len(model.file.Objects)
# an object write straight to the document table, outside any Undo record
model.file.Objects.AddPoint(r3.Point3d(1.0, 2.0, 3.0))
check(len(model.file.Objects) == count + 1, "the unrecorded edit added an object")
before2 = bridge.control_points(ctx.geom_by_name(name))
first = drag("Stale Move")
check(first >= 1, "a stale pre-capture was not reused (fresh snapshot observed)", first)
check(ctx.undo_last() == "Stale Move", "Undo ran")
check(len(model.file.Objects) == count + 1,
      "Undo kept the object added after the pre-capture", len(model.file.Objects))
check(bridge.control_points(ctx.geom_by_name(name)) == before2, "Undo restored the dragged grip")

print("-- an edit that leaves _doc_key unchanged still makes it stale --")
ctx.undo.clear()
check(model.precapture_snapshot(ui._doc_key), "pre-capture taken")
key = ui._doc_key()
victim = [o for o in model.file.Objects if o.Geometry.ObjectType == r3.ObjectType.Point][0]
model.file.Objects.Delete(victim.Attributes.Id)
model.file.Objects.AddPoint(r3.Point3d(-4.0, 5.0, 6.0))
check(ui._doc_key() == key, "the delete + add left _doc_key unchanged")
points = sorted((o.Geometry.Location.X, o.Geometry.Location.Y, o.Geometry.Location.Z) for o in model.file.Objects
                if o.Geometry.ObjectType == r3.ObjectType.Point)
first = drag("Same-key Move")
check(first >= 1, "the pre-capture was not reused (fresh snapshot observed)", first)
check(ctx.undo_last() == "Same-key Move", "Undo ran")
check(sorted((o.Geometry.Location.X, o.Geometry.Location.Y, o.Geometry.Location.Z) for o in model.file.Objects
             if o.Geometry.ObjectType == r3.ObjectType.Point) == points,
      "Undo kept the point as edited after the pre-capture")

print("-- a layer edit after the pre-capture is restored as current, not as captured --")
ctx.undo.clear()
check(model.precapture_snapshot(ui._doc_key), "pre-capture taken")
layer = model.file.Layers[0]
old_color = tuple(layer.Color)
new_color = (12, 34, 56, 255) if old_color != (12, 34, 56, 255) else (1, 2, 3, 255)
layer.Color = new_color
first = drag("Layer Move")
check(ctx.undo_last() == "Layer Move", "Undo ran")
check(tuple(model.file.Layers[0].Color) == new_color,
      "Undo kept the layer colour set after the pre-capture", tuple(model.file.Layers[0].Color))

print("-- a pre-capture is consumed by any change, and a later snapshot makes it stale --")
check(model.precapture_snapshot(ui._doc_key), "pre-capture taken")
model.snapshot()                                   # e.g. Undo/Redo's own snapshot
check(model.take_precaptured() is None, "a later snapshot made the pre-capture stale")
check(model.precapture_snapshot(ui._doc_key), "pre-capture taken")
ctx.add_geometry(curve(r=2.0, z=5.0), "Curve")      # a recorded change consumes it
check(model.precaptured_key() is None, "a recorded change consumed the pre-capture")

print("-- a rotate drag that ends at exactly 0 degrees changes nothing (no Undo, no refusal) --")
from mathutils import Matrix  # noqa: E402
ctx.undo.clear()
ctx.select_by_names([other])
drift = Matrix.Identity(4)
drift[0][1] = 1e-7                                 # float32 preview drift off identity
st = {"kind": gumball.ROTATE, "mode": gumball.ROTATE, "axis_dir": (0.0, 0.0, 1.0),
      "origin": (0.0, 0.0, 0.0), "total": 0.0,
      "defer": {"start": {}, "acc": drift, "selected_names": (other,)}}
before3 = bridge.control_points(ctx.geom_by_name(other))
check(ui._gumball_flush(st) is False, "the identity commit reports no change")
check("transform_error" not in st, "no 'no objects transformed' message", st.get("transform_error"))
check(ctx.undo.undo_names() == [], "no Undo record", ctx.undo.undo_names())
check(bridge.control_points(ctx.geom_by_name(other)) == before3, "the object did not move")

if failures:
    print(f"FAILED: {len(failures)}")
    sys.exit(1)
print("all ok")
