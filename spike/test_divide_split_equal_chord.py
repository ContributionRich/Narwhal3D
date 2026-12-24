"""Integration tests for Divide with Split=Yes + EqualChordLength (Issue #458).

Exercises `DivideCmd` through its native session (stations solved in
`native/command_core/src/divide.rs` on the exact fed curve; the equal-chord solver's own
tests are `native/pure_core/src/divide_chord.rs`) + `UndoStack` + exact rational degree-2
arc geometry.
"""
from __future__ import annotations

import math
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))


def test_divide_cmd_with_undo():
    try:
        import rhino3dm as r3
    except ImportError:
        print("SKIP: test_divide_cmd_with_undo (rhino3dm not installed in this Python)")
        return

    from narwhal3d import native_arclength, commands, nearest
    from narwhal3d.model import NarwhalModel
    from narwhal3d.undo import UndoStack

    class _Obj:
        def __init__(self, name):
            self.name = name

    class _Ctx:
        def __init__(self):
            self.model = NarwhalModel()
            self.undo = UndoStack()
            self._selected = []

        def object_by_name(self, name):
            return None

        def add_geometry(self, geom, base="Curve", layer_index=0):
            attr = r3.ObjectAttributes()
            n = 1
            existing = {o.Attributes.Name for o in self.model.file.Objects}
            while f"{base}{n}" in existing:
                n += 1
            name = f"{base}{n}"
            attr.Name = name
            attr.LayerIndex = layer_index
            self.model.file.Objects.Add(geom, attr)
            return None, name

        def geom_by_name(self, name):
            for o in self.model.file.Objects:
                if o.Attributes.Name == name:
                    return o.Geometry
            return None

        def selected_objects(self):
            return [_Obj(n) for n in self._selected]

        def remove_by_name(self, name):
            for o in list(self.model.file.Objects):
                if o.Attributes.Name == name:
                    self.model.file.Objects.Delete(o.Attributes.Id)

        def note_change(self, name=None):
            if not self.undo.enabled:
                return False
            if self.undo.recording and self.undo.captured:
                return False
            implicit = not self.undo.recording
            if implicit:
                self.undo.begin(name or "Change")
            captured = self.undo.capture(self.model.snapshot())
            if implicit:
                self.undo.end()
            return captured

    def _run_curve(curve, base, tokens):
        ctx = _Ctx()
        _, name = ctx.add_geometry(curve, base)
        ctx._selected = [name]
        cmd = commands.DivideCmd()
        cmd.begin(ctx)
        msg, done = "", False
        for tok in tokens:
            msg, done = cmd.feed(tok, ctx)
            if done:
                break
        return ctx, msg, done

    def _run_semi(tokens):
        semi = r3.Arc(r3.Point3d(0, 0, 0), 10.0, math.pi).ToNurbsCurve()
        return _run_curve(semi, "Semi", tokens)

    ctx, msg, done = _run_semi(["Split=Yes", "EqualChordLength", "5"])
    pieces = [o.Geometry for o in ctx.model.file.Objects]
    assert done and len(pieces) == 7, f"expected 7 pieces, got {len(pieces)} ({msg!r})"
    chords = [
        math.dist(
            (p.PointAtStart.X, p.PointAtStart.Y, p.PointAtStart.Z),
            (p.PointAtEnd.X, p.PointAtEnd.Y, p.PointAtEnd.Z),
        )
        for p in pieces
    ]
    assert all(abs(c - 5.0) < 1e-9 for c in chords[:-1]), f"chords={chords}"
    assert chords[-1] < 5.0 - 1e-3, f"rem={chords[-1]}"
    assert abs(sum(native_arclength.length_of(p) for p in pieces) - 10.0 * math.pi) < 1e-9
    for i in range(len(pieces) - 1):
        a, b = pieces[i].PointAtEnd, pieces[i + 1].PointAtStart
        assert math.dist((a.X, a.Y, a.Z), (b.X, b.Y, b.Z)) < 1e-9
    assert all(p.ToNurbsCurve().IsRational and p.ToNurbsCurve().Degree == 2 for p in pieces)

    # One Undo restores the single original curve.
    assert ctx.undo.undo(ctx.model.snapshot(), restore=ctx.model.restore) is not None
    restored = list(ctx.model.file.Objects)
    assert len(restored) == 1
    assert abs(native_arclength.length_of(restored[0].Geometry) - 10.0 * math.pi) < 1e-9

    # DeleteRemainder=Yes drops the 7th piece.
    ctx2, msg2, done2 = _run_semi(["Split=Yes", "DeleteRemainder=Yes", "EqualChordLength", "5"])
    pieces2 = [o.Geometry for o in ctx2.model.file.Objects]
    assert done2 and len(pieces2) == 6 and "deleted the shorter remainder" in msg2

    # Closed circle r=10, EqualChordLength=10 => 6 exact pieces (seam cut required), each chord 10.
    circle10 = r3.Circle(r3.Point3d(0, 0, 0), 10.0).ToNurbsCurve()
    ctx3, msg3, done3 = _run_curve(circle10, "Circle", ["Split=Yes", "EqualChordLength", "10"])
    pieces3 = [o.Geometry for o in ctx3.model.file.Objects]
    assert done3 and len(pieces3) == 6, f"expected 6 pieces on closed circle, got {len(pieces3)} ({msg3!r})"
    chords3 = [
        math.dist(
            (p.PointAtStart.X, p.PointAtStart.Y, p.PointAtStart.Z),
            (p.PointAtEnd.X, p.PointAtEnd.Y, p.PointAtEnd.Z),
        )
        for p in pieces3
    ]
    assert all(abs(c - 10.0) < 1e-9 for c in chords3), f"circle chords={chords3}"
    assert ctx3.undo.undo(ctx3.model.snapshot(), restore=ctx3.model.restore) is not None
    assert len(list(ctx3.model.file.Objects)) == 1

    # Placed points (Split=No) sit ON the exact curve at exact arc-length / chord stations --
    # never on a sampled polygon (64 samples put a r=10 circle's points ~1e-2 inside it).
    def _points(curve, tokens):
        ctx, msg, done = _run_curve(curve, "Src", tokens)
        pts = [(o.Geometry.Location.X, o.Geometry.Location.Y, o.Geometry.Location.Z)
               for o in ctx.model.file.Objects if isinstance(o.Geometry, r3.Point)]
        assert done, msg
        return pts

    def _angle(p):
        return math.atan2(p[1], p[0]) % (2.0 * math.pi)

    circle = r3.Circle(r3.Point3d(0, 0, 0), 10.0).ToNurbsCurve()
    pts = _points(circle, ["7"])
    assert len(pts) == 8, pts
    for k, p in enumerate(pts[:-1]):
        assert abs(math.hypot(p[0], p[1]) - 10.0) < 1e-9 and abs(p[2]) < 1e-12, (k, p)
        assert abs(_angle(p) - 2.0 * math.pi * k / 7) < 1e-9, (k, p)
    pts = _points(circle, ["Length", "7"])
    assert len(pts) == 9, pts                     # 2*pi*10 = 62.83: stations 0, 7, ..., 56
    for k, p in enumerate(pts):
        assert abs(math.hypot(p[0], p[1]) - 10.0) < 1e-9, (k, p)
        assert abs(_angle(p) - 0.7 * k) < 1e-9, (k, p)
    semi = r3.Arc(r3.Point3d(0, 0, 0), 10.0, math.pi).ToNurbsCurve()
    pts = _points(semi, ["EqualChordLength", "5"])
    assert len(pts) == 7, pts
    for a, b in zip(pts, pts[1:]):
        assert abs(math.hypot(b[0], b[1]) - 10.0) < 1e-9 and abs(math.dist(a, b) - 5.0) < 1e-9

    # A high-curvature, non-uniform cubic: every point on the curve, arc spacing exact.
    wiggle = r3.NurbsCurve.Create(False, 3, [r3.Point3d(*c) for c in (
        (0, 0, 0), (1, 6, 0), (1.5, -6, 1), (3, 6, 0), (3.2, -5, -1), (6, 0, 0))])
    total = native_arclength.length_of(wiggle)
    pts = _points(wiggle, ["5"])
    assert len(pts) == 6, pts
    params = []
    for p in pts:
        t = nearest.closest_point_on_curve(wiggle, p).t
        q = wiggle.PointAt(t)
        assert math.dist(p, (q.X, q.Y, q.Z)) < 1e-9, (p, q)
        params.append(t)
    for k, t in enumerate(params):
        s = native_arclength.length_of(wiggle, wiggle.Domain.T0, t)
        assert abs(s - total * k / 5) < 1e-9, (k, s, total)
    # An arc or circle stored as an arc is split into arcs: the pieces keep their class.
    ctx = _Ctx()
    ring = r3.ArcCurve.CreateFromCircle(r3.Circle(r3.Point3d(0, 0, 0), 5.0))
    _, name = ctx.add_geometry(ring, "Ring")
    assert isinstance(ctx.geom_by_name(name), r3.ArcCurve)
    ctx._selected = [name]
    cmd = commands.DivideCmd()
    cmd.begin(ctx)
    for tok in ("Split=Yes", "4"):
        msg, done = cmd.feed(tok, ctx)
    pieces = [o.Geometry for o in ctx.model.file.Objects]
    assert done and len(pieces) == 4, msg
    assert all(isinstance(p, r3.ArcCurve) for p in pieces), [type(p) for p in pieces]
    assert all(abs(native_arclength.length_of(p) - 2.5 * math.pi) < 1e-9 for p in pieces)

    # SubCrv: the shared picker chooses part of a 10-unit line; the session divides only that
    # part and refuses Split while it is in use.
    ctx = _Ctx()
    _, name = ctx.add_geometry(r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0)), "Src")
    cmd = commands.DivideCmd()
    cmd.begin(ctx)
    msg, done = cmd.feed("SubCrv", ctx)
    assert not done and cmd._subcrv_state is not None, msg
    msg, done = cmd.feed("Split=Yes", ctx)
    assert not done and "Split with SubCrv is not supported" in msg, msg
    for tok in (name, "2,0,0", "6,0,0"):
        msg, done = cmd.feed(tok, ctx)
        assert not done, msg
    assert cmd._subcrv_state is None and cmd.prompt.startswith("Number of segments"), cmd.prompt
    msg, done = cmd.feed("4", ctx)
    pts = sorted(o.Geometry.Location.X for o in ctx.model.file.Objects
                 if isinstance(o.Geometry, r3.Point))
    assert done and msg == "Placed 5 point(s) on 1 curve(s)", msg
    assert all(abs(x - want) < 1e-12 for x, want in zip(pts, (2, 3, 4, 5, 6))), pts
    assert ctx.geom_by_name(name) is not None and len(pts) == 5
    print("PASS: test_divide_cmd_with_undo")


if __name__ == "__main__":
    test_divide_cmd_with_undo()
