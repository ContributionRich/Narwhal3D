"""Dynamic Extend (#457) in the real app: typed, picked, cancelled, undone and saved.

Every answer goes through the app session: typed lines and Esc as the command line sends them,
an object pick through `ui._answer_objects_step_with_click`, a point pick through
`ui._feed_constrained_point`. Only the click's ray is given (`object_pick_location`), because a
background window has no viewport. The rules are in native/pure_core/src/extend_command.rs; a
mutant of them must turn this suite red.
"""
import math
import os
import sys
import tempfile

import bpy
import rhino3dm as r3

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)
from narwhal3d import bridge, preview, ui  # noqa: E402
from narwhal3d import cplane  # noqa: E402
from narwhal3d.model import NarwhalModel  # noqa: E402

app = ui.app_state
XZ_ARC = ((6.0, 2.0, 3.0), (1.0 + 5.0 * math.sqrt(0.5), 2.0, 3.0 + 5.0 * math.sqrt(0.5)),
          (1.0, 2.0, 8.0))            # a quarter circle about (1,2,3), radius 5, not in World XY


def fresh(geometry):
    for ob in list(bpy.data.objects):
        bpy.data.objects.remove(ob, do_unlink=True)
    app.set_model(NarwhalModel())
    _, name = app.ctx.add_geometry(geometry, "Crv")
    app.ctx.select_by_names([], already_expanded=True)
    app.ctx.undo.clear()
    return name


def xyz(p):
    return (p.X, p.Y, p.Z)


def document():
    """The exact ends of every curve in the document, and that each has its scene object."""
    out = []
    for f in app.ctx.model.file.Objects:
        assert app.ctx.object_by_name(f.Attributes.Name) is not None, f.Attributes.Name
        out.append((xyz(f.Geometry.PointAtStart), xyz(f.Geometry.PointAtEnd)))
    return out


def near(a, b, tol=1e-9):
    return math.dist(a, b) <= tol


def pick_object(name, where):
    saved = ui._last_click_hit, ui.object_pick_location
    ui._last_click_hit, ui.object_pick_location = name, lambda *_args: where
    try:
        ui._answer_objects_step_with_click(None, None, None, 0, 0)
    finally:
        ui._last_click_hit, ui.object_pick_location = saved


def begin(geometry, where, options=()):
    """Extend, its options, Enter for dynamic, then the curve picked at `where`."""
    name = fresh(geometry)
    app.feed_line("Extend")
    for text in (*options, ""):
        app.feed_line(text)
    pick_object(name, where)
    assert "Pick the end of the extension" in app.active_command.prompt, app.history[-3:]
    return document()


def line():
    return bridge.make_line((0.0, 0.0, 0.0), (10.0, 0.0, 0.0))


def arc():
    return r3.NurbsCurve.CreateFromArc(r3.Arc(*(r3.Point3d(*p) for p in XZ_ARC)))


def finished(label):
    assert app.active_command is None, f"{label}: {app.history[-3:]}"
    ends = document()
    assert len(ends) == 1, f"{label}: one longer curve {ends}"
    return ends[0]


def picked_end_and_one_undo():
    before = begin(line(), (9.5, 0.0, 0.0))
    ui._feed_constrained_point(app, (14.0, 3.0, 0.0))
    start, end = finished("picked end")
    assert near(start, (0, 0, 0)) and near(end, (14, 0, 0)), (start, end)
    app.feed_line("Undo")
    assert document() == before, "one Undo restores the line"
    app.feed_line("Redo")
    assert document() == [(start, end)], "Redo restores the extension"
    print("PASS: a picked point projects onto the line; one Undo, one Redo")


def picked_start_projects_backwards():
    """The host's tangent at the start points into the curve; Rust must turn it around."""
    begin(line(), (0.5, 0.0, 0.0))
    ui._feed_constrained_point(app, (-4.0, 3.0, 0.0))
    start, end = finished("picked start")
    assert near(start, (-4, 0, 0)) and near(end, (10, 0, 0)), (start, end)
    begin(arc(), XZ_ARC[0])
    ui._feed_constrained_point(app, (1.0, 9.0, -20.0))
    start, end = finished("picked arc start")
    assert near(start, (1.0, 2.0, -2.0)) and near(end, XZ_ARC[2]), (start, end)
    print("PASS: a pick past the start extends the start, on a line and on an arc")


def typed_length_at_the_picked_start():
    begin(line(), (0.5, 0.0, 0.0))
    app.feed_line("2.5")
    start, end = finished("typed length")
    assert near(start, (-2.5, 0, 0)) and near(end, (10, 0, 0)), (start, end)
    print("PASS: a typed length extends the end nearest the pick")


def arc_keeps_its_circle_and_saves():
    begin(arc(), XZ_ARC[2])
    ui._feed_constrained_point(app, (-9.0, 7.0, 3.0))
    start, end = finished("arc")
    assert near(start, XZ_ARC[0]) and near(end, (-4.0, 2.0, 3.0)), (start, end)
    with tempfile.TemporaryDirectory() as folder:
        path = os.path.join(folder, "extend.3dm")
        assert app.ctx.model.file.Write(path, 8)
        saved = [o.Geometry for o in r3.File3dm.Read(path).Objects]
    circle = saved[0].TryGetArc()
    assert len(saved) == 1 and abs(circle.Radius - 5.0) < 1e-12, circle
    assert near(xyz(circle.Center), (1, 2, 3)) and near(xyz(saved[0].PointAtEnd), end)
    print("PASS: an arc off World XY keeps its circle, also after save and reload")


def refusals_and_cancel_change_nothing():
    for options, answer, words in (((), "w8,3,0", "OURS"), ((), "-1", "must be positive"),
                                   ((), "nonsense", "invalid point or length 'nonsense'"),
                                   (("Type=Arc",), "w14,3,0", "BE an arc"),
                                   (("Type=Smooth",), "w14,3,0", "Smooth is not implemented")):
        before = begin(line(), (9.5, 0.0, 0.0), options)
        app.feed_line(answer)
        assert any(words in said for said in app.history[-2:]), (answer, app.history[-3:])
        assert app.active_command is not None, f"{answer}: the prompt stays"
        app.cancel()                                                # Esc
        assert app.active_command is None and document() == before
        assert not app.ctx.undo.can_undo, f"{answer}: no Undo step"
    before = begin(line(), (9.5, 0.0, 0.0))
    app.feed_line("")
    assert app.active_command is None and document() == before and not app.ctx.undo.can_undo
    print("PASS: refusals keep the prompt; Esc and Enter leave the document and Undo alone")


def live_preview_matches_the_result():
    before = begin(line(), (9.5, 0.0, 0.0))
    command = app.active_command

    def drawn(cursor):
        return preview.segments("extend", command.args, cursor, cplane.WORLD_TOP,
                                resolve=app.ctx.geom_by_name, cmd=command)

    shown = drawn((14.0, 3.0, 0.0))
    assert len(shown) == 1 and near(shown[0][0], (10, 0, 0)) and near(shown[0][-1], (14, 0, 0))
    assert drawn((8.0, 3.0, 0.0)) == [], "nothing is drawn behind the end"
    assert document() == before and not app.ctx.undo.can_undo
    app.cancel()
    print("PASS: the live preview shows the extension and changes nothing")


picked_end_and_one_undo()
picked_start_projects_backwards()
typed_length_at_the_picked_start()
arc_keeps_its_circle_and_saves()
refusals_and_cancel_change_nothing()
live_preview_matches_the_result()
print("PASS: dynamic Extend in the app")
