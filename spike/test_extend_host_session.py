"""`ExtendCmd` host glue without a window: the curves it feeds and the live dynamic preview.
A polycurve's end segments must be fed, else its arc end is not seen and Natural refuses it."""
import math
import os
import sys

import rhino3dm as r3

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from narwhal3d import commands  # noqa: E402


class Ctx:
    def __init__(self, **geoms):
        self.geoms = geoms

    def geom_by_name(self, name):
        return self.geoms.get(name)


def dynamic(geom, pick):
    ctx = Ctx(C=geom)
    cmd = commands.ExtendCmd()
    cmd.begin(ctx)
    assert cmd._feed("", ctx)[1] is False
    cmd.pick_points = {cmd.step_index: pick}
    message, done = cmd._feed("C", ctx)
    assert not done and cmd.prompt.startswith("Pick the end of the extension"), message
    return cmd, ctx


def line_then_arc():
    pc = r3.PolyCurve()
    assert pc.Append(r3.LineCurve(r3.Point3d(-3, 0, 0), r3.Point3d(0, 0, 0)))
    arc = r3.Arc(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 0), r3.Point3d(2, 0, 0))
    assert pc.Append(arc.ToNurbsCurve())
    return pc


def polycurve_arc_end_previews_on_its_circle():
    cmd, ctx = dynamic(line_then_arc(), (1.9, 0.1, 0.0))
    shown = cmd.preview_curves(ctx.geom_by_name, (1.0, -3.0, 0.0))
    assert len(shown) == 1, f"the arc end must preview an arc, got {shown!r}"
    pts = shown[0]
    assert len(pts) > 2 and all(abs(math.dist(p, (1, 0, 0)) - 1.0) <= 1e-9 for p in pts), pts
    assert math.dist(pts[0], (2, 0, 0)) <= 1e-9 and math.dist(pts[-1], (1, -1, 0)) <= 1e-9, pts
    print("PASS: a polycurve's arc end is fed and previews on its circle")


def line_preview_follows_the_cursor_and_changes_nothing():
    line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
    cmd, ctx = dynamic(line, (9.5, 0.0, 0.0))
    prompt = cmd.prompt
    shown = cmd.preview_curves(ctx.geom_by_name, (14.0, 3.0, 0.0))
    assert shown == [[(10.0, 0.0, 0.0), (14.0, 0.0, 0.0)]], shown
    assert cmd.preview_curves(ctx.geom_by_name, (8.0, 3.0, 0.0)) == [], "nothing behind the end"
    assert cmd.preview_curves(ctx.geom_by_name, None) == []
    assert cmd.prompt == prompt and ctx.geoms["C"] is line
    assert line.PointAtEnd == r3.Point3d(10, 0, 0)
    print("PASS: the line preview follows the cursor and changes nothing")


class Model:
    """Object ids by name and the registry revision (advanced by each Undo record)."""
    file = type("File", (), {"Objects": ()})

    def __init__(self, ctx):
        self.ctx, self.ids, self.revision, self.removed = ctx, {}, 0, []

    def object_registry_revision(self):
        return {"revision": self.revision}

    def object_id_by_name(self, name):
        return self.ids.get(name)

    def replace_geometry(self, oid, geom):
        name = next(n for n, i in self.ids.items() if i == oid)
        self.ctx.geoms[name] = geom
        return True

    def remove_object(self, oid):
        self.removed.append(oid)


def extend_by_two(join):
    """`Extend 2` on a 10 mm line with Join=`join`: the document after it."""
    ctx = Ctx(C=r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0)))
    ctx.model = Model(ctx)
    ctx.model.ids["C"], ctx.added = "id-C", []
    ctx.note_change = lambda _name: setattr(ctx.model, "revision", ctx.model.revision + 1)
    ctx.object_by_name = lambda _name: None
    ctx.add_geometry = lambda g, base, layer: ctx.added.append(g) or (None, f"{base} 01")
    cmd = commands.ExtendCmd()
    cmd.begin(ctx)
    for line in (f"Join={join}", "2"):
        cmd._feed(line, ctx)
    cmd.pick_points = {cmd.step_index: (9.0, 0.0, 0.0)}
    cmd._feed("C", ctx)
    message, done = cmd._feed("", ctx)
    assert done and message.startswith("Extended C by 2"), message
    return ctx


def merge_keeps_the_object_and_join_no_adds_one():
    ctx = extend_by_two("Merge")
    assert ctx.model.ids == {"C": "id-C"} and not ctx.model.removed and not ctx.added
    assert ctx.geoms["C"].PointAtEnd == r3.Point3d(12, 0, 0)
    ctx = extend_by_two("No")
    assert ctx.geoms["C"].PointAtEnd == r3.Point3d(10, 0, 0) and not ctx.model.removed
    assert len(ctx.added) == 1 and ctx.added[0].PointAtStart == r3.Point3d(10, 0, 0)
    print("PASS: Merge keeps the object id; Join=No adds a separate curve")


merge_keeps_the_object_and_join_no_adds_one()
polycurve_arc_end_previews_on_its_circle()
line_preview_follows_the_cursor_and_changes_nothing()
print("PASS: Extend host session")
