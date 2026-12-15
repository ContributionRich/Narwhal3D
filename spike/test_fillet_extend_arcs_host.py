"""Fillet and Chamfer ExtendArcsBy=Line in the actual document (#503).

Production NarwhalContext under Blender with real rhino3dm curves: the short arc is
extended by its tangent LINE (Rust ext_mode chooses the arc end or start), the
fillet arc/chamfer line lands exactly, one Undo restores the inputs, Redo and a
NarwhalModel save/reopen keep the exact result. Python is only the host boundary.
"""
import math
import os
import sys
import tempfile
import types
import unittest
from pathlib import Path

import bpy
import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
package = types.ModuleType("narwhal3d")
package.__path__ = [str(ROOT / "narwhal3d")]
sys.modules.setdefault("narwhal3d", package)
from narwhal3d import bridge, commands, model  # noqa: E402

TOL = 1e-9


def _arc(reverse):
    # Quarter arc r=10 about the origin from (10,0) to (0,10); the line x=-5 lies
    # past its (0,10) end, so only a tangent-line extension of that end reaches it.
    curve = bridge.make_arc((10, 0, 0), (10 * math.sqrt(.5), 10 * math.sqrt(.5), 0), (0, 10, 0))
    if reverse:
        curve.Reverse()       # the end to extend is now the arc's START
    return curve


def _xyz(p):
    return (p.X, p.Y, p.Z)


class ExtendArcsByLineDocument(unittest.TestCase):
    def context(self, reverse):
        bpy.data.batch_remove(list(bpy.data.objects))
        ctx = commands.NarwhalContext(model.NarwhalModel())
        ctx.model.add_object(_arc(reverse), "ArcA", 0)
        ctx.model.add_object(r3.LineCurve(r3.Point3d(-5, 20, 0), r3.Point3d(-5, 30, 0)), "LineB", 0)
        ctx.rebuild_display()
        return ctx

    def run_command(self, ctx, key, configure):
        command = type(commands.COMMANDS[key])()
        message, done = command.feed("ExtendArcsBy=Line", ctx)
        self.assertFalse(done, message)
        self.assertEqual(command.opt["ExtendArcsBy"], "Line")
        configure(command)
        command.args = ["ArcA", "LineB"]
        ctx.begin_undo(command.name)
        try:
            message, done = command.execute(ctx)
        finally:
            ctx.end_undo()
        self.assertTrue(done, message)
        return message

    def curves(self, document):
        return [o.Geometry for o in document.file.Objects]

    def assert_extended(self, curves, corner_shape):
        """The arc keeps its exact r=10 quarter and gains a tangent line from (0,10);
        `corner_shape` checks the line's far end and the fillet/chamfer piece."""
        arcs = [a for a in (c.TryGetArc() for c in curves) if a is not None]
        extended = [c for c in curves if isinstance(c, r3.PolyCurve)]
        self.assertEqual(len(extended), 1, [type(c).__name__ for c in curves])
        poly = extended[0]
        self.assertEqual(poly.SegmentCount, 2)
        segments = [poly.SegmentCurve(i) for i in range(2)]
        arc_part = [s for s in segments if s.TryGetArc() is not None]
        line_part = [s for s in segments if isinstance(s, r3.LineCurve)]
        self.assertEqual((len(arc_part), len(line_part)), (1, 1))
        arc = arc_part[0].TryGetArc()
        self.assertLess(abs(arc.Radius - 10.0), TOL)
        self.assertLess(math.dist(_xyz(arc.Center), (0, 0, 0)), TOL)
        ends = {tuple(round(v, 9) + 0.0 for v in _xyz(p))
                for p in (line_part[0].PointAtStart, line_part[0].PointAtEnd)}
        self.assertIn((0.0, 10.0, 0.0), ends)
        corner_shape(arcs, ends)

    def fillet_corner(self, arcs, ends):
        self.assertIn((-4.0, 10.0, 0.0), ends)
        fillets = [a for a in arcs if abs(a.Radius - 1.0) < TOL]
        self.assertEqual(len(fillets), 1)
        self.assertLess(math.dist(_xyz(fillets[0].Center), (-4.0, 11.0, 0.0)), TOL)

    def check_undo_redo_reopen(self, ctx, before, corner_shape):
        self.assertEqual(len(ctx.undo.undo_names()), 1)
        ctx.undo_last()
        self.assertEqual(sorted(o.Attributes.Name for o in ctx.model.file.Objects), ["ArcA", "LineB"])
        restored = ctx.geom_by_name("ArcA")
        self.assertLess(math.dist(_xyz(restored.PointAtStart), before[0]), TOL)
        self.assertLess(math.dist(_xyz(restored.PointAtEnd), before[1]), TOL)
        ctx.redo_last()
        self.assert_extended(self.curves(ctx.model), corner_shape)
        with tempfile.TemporaryDirectory(prefix="extend-arcs-") as tmp:
            path = os.path.join(tmp, "extend.3dm")
            self.assertTrue(ctx.model.save(path))
            self.assert_extended(self.curves(model.NarwhalModel.load(path)), corner_shape)

    def test_fillet_extends_arc_end_and_start_by_line(self):
        for reverse in (False, True):
            with self.subTest(arc_start=reverse):
                ctx = self.context(reverse)
                arc = ctx.geom_by_name("ArcA")
                before = (_xyz(arc.PointAtStart), _xyz(arc.PointAtEnd))
                message = self.run_command(ctx, "fillet",
                                           lambda c: c.opt.__setitem__("Radius", 1.0))
                self.assertIn("fillet R1", message)
                self.assert_extended(self.curves(ctx.model), self.fillet_corner)
                self.check_undo_redo_reopen(ctx, before, self.fillet_corner)

    def test_chamfer_extends_arc_end_and_start_by_line(self):
        def chamfer_corner(_arcs, ends):
            # Chamfer cuts 1 back from the virtual corner (-5,10) along the extension.
            self.assertIn((-4.0, 10.0, 0.0), ends)

        for reverse in (False, True):
            with self.subTest(arc_start=reverse):
                ctx = self.context(reverse)
                arc = ctx.geom_by_name("ArcA")
                before = (_xyz(arc.PointAtStart), _xyz(arc.PointAtEnd))
                self.run_command(ctx, "chamfer", lambda c: setattr(c, "distances", [1.0, 1.0]))
                self.assert_extended(self.curves(ctx.model), chamfer_corner)
                self.check_undo_redo_reopen(ctx, before, chamfer_corner)


if __name__ == "__main__":
    result = unittest.main(argv=[sys.argv[0]], exit=False).result
    if not result.wasSuccessful():
        raise RuntimeError("ExtendArcsBy=Line document checks failed")
