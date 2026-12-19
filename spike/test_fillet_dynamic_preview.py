"""Host/command acceptance tests for Fillet (curves) Dynamic=Yes (#505)."""
from __future__ import annotations

import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [str(ROOT / "narwhal3d")]
    _pkg.__package__ = "narwhal3d"
    sys.modules["narwhal3d"] = _pkg

from narwhal3d import coords, cplane, native_preview, options as opts, preview  # noqa: E402
from spike.test_fillet_chamfer_options import (  # noqa: E402
    _UndoableCurveCtx,
    _load_isolated_curve_fillet_commands,
)


def _parse_number(text):
    val, err = coords.parse_scalar(text)
    if err:
        raise ValueError(err)
    return val


def _parse_point(text, plane=None, last=None):
    pt, err = coords.resolve(text, plane or cplane.WORLD_TOP, last)
    if err:
        raise ValueError(err)
    return pt


def _load_fillet_cmd():
    ns, fillet_mod, r3_stub, cleanup = _load_isolated_curve_fillet_commands()

    class _Base(ns["Command"]):
        options = ()
        steps = ()

        def __init__(self):
            super().__init__()
            self.pending_option = None

        @property
        def prompt(self):
            base = self.steps[self.step_index][0] if self.step_index < len(self.steps) else ""
            return opts.format_prompt(base, self.options, self.opt)

        def _active_cplane(self, ctx):
            return cplane.WORLD_TOP

        def _last_point(self):
            return None

        def _numeric_input_wins(self, text):
            if self.step_index >= len(self.steps) or self.steps[self.step_index][1] != "distance":
                return False
            try:
                _parse_number(text)
                return True
            except ValueError:
                return False

        def _match_visible(self, text):
            return opts.match(text, self.options, self.opt)

        def _enter_default(self, ctx):
            return None

        def _feed(self, text, ctx):
            raw = (text or "").strip()
            if not raw:
                rep = self._enter_default(ctx)
                if rep is not None:
                    self.args.append(rep)
                    self.step_index += 1
                    if self.step_index >= len(self.steps):
                        return self.execute(ctx)
                    return None, False
                return f"{self.name} cancelled", True
            return super()._feed(text, ctx)

    ns["__name__"] = "narwhal3d.commands"
    ns["__package__"] = "narwhal3d"
    ns["Command"] = _Base
    ns["DISTANCE"] = "distance"
    ns["parse_number"] = _parse_number
    ns["parse_point"] = _parse_point

    import ast

    src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
    tree = ast.parse(src, filename="commands.py")
    extracted = ast.Module(
        body=[n for n in tree.body if isinstance(n, ast.ClassDef) and n.name in {"_TwoCurveCmd", "FilletCmd"}],
        type_ignores=[],
    )
    exec(compile(extracted, "commands.py", "exec"), ns)
    return ns["FilletCmd"], fillet_mod, r3_stub, cleanup


class FilletDynamicPreviewTests(unittest.TestCase):
    def setUp(self):
        self.FilletCmd, self.fillet, self.r3, cleanup = _load_fillet_cmd()
        self.addCleanup(cleanup)
        self.FilletCmd._sticky_radius[0] = 1.0

    def _ctx_90deg(self):
        r3 = self.r3
        la = r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(10.0, 0.0, 0.0))
        lb = r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(0.0, 10.0, 0.0))
        return _UndoableCurveCtx([("LineA", la), ("LineB", lb)])

    def test_dynamic_yes_two_point_preview_equals_result_and_preserves_undo(self):
        ctx = self._ctx_90deg()
        cmd = self.FilletCmd()
        cmd.begin(ctx)
        msg, done = cmd.feed("Dynamic=Yes", ctx)
        self.assertFalse(done, msg)
        self.assertTrue(cmd.opt["Dynamic"])
        self.assertTrue(preview.has_preview("fillet"))

        # Before both curves are picked, preview is empty.
        cmd.feed("LineA", ctx)
        self.assertEqual(
            preview.segments("fillet", cmd.args, (2.0, 0.0, 0.0), cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd),
            [],
        )

        # After both curves are picked, command waits at radius prompt without changing document/Undo.
        msg2, done2 = cmd.feed("LineB", ctx)
        self.assertFalse(done2, msg2)
        self.assertEqual(len(ctx.model._objects), 2)
        self.assertEqual(len(ctx._undo_stack), 0)

        # Pick first radius point at (1, 1, 0), move cursor to (3.5, 1, 0) -> R=2.5.
        msg3, done3 = cmd.feed("1,1,0", ctx)
        self.assertFalse(done3, msg3)
        segs = preview.segments("fillet", cmd.args, (3.5, 1.0, 0.0), cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd)
        self.assertEqual(len(segs), 3)
        arc_pts = segs[0]
        self.assertEqual(len(arc_pts), 65)
        for pt in arc_pts:
            self.assertAlmostEqual(math.dist(pt, (2.5, 2.5, 0.0)), 2.5, delta=1e-9)

        # Document and Undo remain untouched during preview.
        self.assertEqual(len(ctx.model._objects), 2)
        self.assertEqual(len(ctx._undo_stack), 0)

        # Pick second point (3.5, 1, 0) -> commits R=2.5 matching preview centre/radius.
        ctx.begin_command()
        msg4, done4 = cmd.feed("3.5,1,0", ctx)
        self.assertTrue(done4, msg4)
        fillet_arc = ctx.added[-1][1].TryGetArc()
        self.assertAlmostEqual(fillet_arc.Radius, 2.5, delta=1e-9)
        self.assertAlmostEqual(fillet_arc.Center.X, 2.5, delta=1e-9)
        self.assertAlmostEqual(fillet_arc.Center.Y, 2.5, delta=1e-9)
        self.assertEqual(len(ctx._undo_stack), 1)
        ctx.undo()
        self.assertEqual(sorted(ctx.model.names()), ["LineA", "LineB"])

    def test_typed_radius_dynamic_no_and_escape_cancel(self):
        ctx = self._ctx_90deg()
        # Dynamic=Yes + typed radius gives matching preview and final arc.
        cmd = self.FilletCmd()
        cmd.begin(ctx)
        cmd.feed("Dynamic=Yes", ctx)
        cmd.feed("Radius=2", ctx)
        cmd.feed("LineA", ctx)
        cmd.feed("LineB", ctx)
        segs = preview.segments("fillet", cmd.args, (9.0, 9.0, 0.0), cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd)
        self.assertEqual(len(segs), 3)
        for pt in segs[0]:
            self.assertAlmostEqual(math.dist(pt, (2.0, 2.0, 0.0)), 2.0, delta=1e-9)

        # Cancel after first radius point leaves document and Undo unchanged.
        cmd.feed("0,0,0", ctx)
        msg_c, done_c = cmd.feed("", ctx)
        self.assertTrue(done_c)
        self.assertIn("cancelled", msg_c)
        self.assertEqual(len(ctx.model._objects), 2)
        self.assertEqual(len(ctx._undo_stack), 0)

        # Typing a bare radius at the dynamic prompt commits that exact radius.
        cmd_num = self.FilletCmd()
        cmd_num.begin(ctx)
        cmd_num.feed("Dynamic=Yes", ctx)
        cmd_num.feed("LineA", ctx)
        cmd_num.feed("LineB", ctx)
        ctx.begin_command()
        msg_num, done_num = cmd_num.feed("2.25", ctx)
        self.assertTrue(done_num, msg_num)
        self.assertAlmostEqual(ctx.added[-1][1].TryGetArc().Radius, 2.25, delta=1e-9)
        ctx.undo()

        # Toggling Dynamic=No after picking both curves (and even first radius point) completes with Radius.
        cmd_toggle_off = self.FilletCmd()
        cmd_toggle_off.begin(ctx)
        cmd_toggle_off.feed("Dynamic=Yes", ctx)
        cmd_toggle_off.feed("Radius=1.75", ctx)
        cmd_toggle_off.feed("LineA", ctx)
        cmd_toggle_off.feed("LineB", ctx)
        cmd_toggle_off.feed("0,0,0", ctx)
        ctx.begin_command()
        msg_off, done_off = cmd_toggle_off.feed("Dynamic=No", ctx)
        self.assertTrue(done_off, msg_off)
        self.assertAlmostEqual(ctx.added[-1][1].TryGetArc().Radius, 1.75, delta=1e-9)
        ctx.undo()

        # Dynamic=No shows no preview and commits immediately on second curve with typed radius.
        cmd_off = self.FilletCmd()
        cmd_off.begin(ctx)
        cmd_off.feed("Dynamic=No", ctx)
        cmd_off.feed("Radius=1.5", ctx)
        cmd_off.feed("LineA", ctx)
        self.assertEqual(
            preview.segments("fillet", ["LineA", "LineB"], (4.0, 0.0, 0.0), cplane.WORLD_TOP, resolve=ctx.geom_by_name, cmd=cmd_off),
            [],
        )
        ctx.begin_command()
        msg_done, done_done = cmd_off.feed("LineB", ctx)
        self.assertTrue(done_done, msg_done)
        self.assertAlmostEqual(ctx.added[-1][1].TryGetArc().Radius, 1.5, delta=1e-9)

    def test_missing_native_refuses_explicitly(self):
        ctx = self._ctx_90deg()
        cmd = self.FilletCmd()
        cmd.begin(ctx)
        cmd.feed("Dynamic=Yes", ctx)
        cmd.feed("LineA", ctx)
        cmd.feed("LineB", ctx)
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_preview._libs.clear()
            with self.assertRaises(native_preview.NativePreviewError):
                cmd.preview_curves(ctx.geom_by_name, (3.0, 0.0, 0.0))
        native_preview._libs.clear()


if __name__ == "__main__":
    unittest.main(verbosity=2)
