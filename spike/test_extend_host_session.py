"""Extend's host glue without a window: what `ExtendCmd` feeds its native session and the live
dynamic preview it draws from it. Runs on the bundled Python (rhino3dm + the native libraries).

A polycurve is fed with its end segments first; without them the session sees only the whole
curve's NURBS, cannot tell that it ends in an arc, and a Natural extension there is refused.
"""
import math
import os
import sys

import rhino3dm as r3

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from narwhal3d import commands  # noqa: E402


class Ctx:
    """The document as `ExtendCmd` reads it: names to geometry, nothing else."""

    def __init__(self, **geoms):
        self.geoms = geoms

    def geom_by_name(self, name):
        return self.geoms.get(name)


def dynamic(geom, pick):
    """`Extend`, Enter for dynamic extend, then the curve picked near `pick`."""
    ctx = Ctx(C=geom)
    cmd = commands.ExtendCmd()
    cmd.begin(ctx)
    assert cmd._feed("", ctx)[1] is False
    cmd.pick_points = {cmd.step_index: pick}
    message, done = cmd._feed("C", ctx)
    assert not done and cmd.prompt.startswith("Pick the end of the extension"), (message, cmd.prompt)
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


polycurve_arc_end_previews_on_its_circle()
line_preview_follows_the_cursor_and_changes_nothing()
print("PASS: Extend host session")
