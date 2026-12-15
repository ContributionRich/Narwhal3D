"""Host integration suite for native `Line` UI-state, preview, and constraint parity (#219).

Verifies `LineCmd` / `_NativeLineCmd` backed by `native/command_core` (`NC_COMMAND_LINE`,
`nc_session_line_state`, `NC_EFFECT_CREATE_LINE`) against:
1. Published `steps`, `step_index`, `args`, `opt['BothSides']`, `active_modes()`, and
   `axis_constraint(plane)` across Plain, `BothSides`, `Vertical`, `Angled`, `FourPoint`,
   and `Bisector` in Top, Front, and Right CPlanes.
2. Live `ui.py` consumers (`_constraint_prompt`, `constrain_pick`, `apply_ortho`,
   `typed_size_cursor`, `_command_axis_constraint`, `_snap_base`) and `preview.segments`
   with exact endpoint parity between live preview and committed `LineCurve` producers.
3. Zero-length re-prompt retention, cancel leaving document/Undo unchanged, single
   Undo/Redo record, `.3dm` save/reload, host compatibility hand-off (`Normal`,
   `Perpendicular`, `Tangent`, `Extension`), and retirement of Python twins.
"""
from __future__ import annotations

import ast
import copy
import importlib.util
import itertools
import math
from pathlib import Path
import sys
import tempfile
import types
import unittest

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
pkg.__package__ = "narwhal3d"
sys.modules["narwhal3d"] = pkg


def _load(name: str, rel: str):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("cplane", "narwhal3d/cplane.py")
coords = _load("coords", "narwhal3d/coords.py")
bridge = _load("bridge", "narwhal3d/bridge.py")
_load("options", "narwhal3d/options.py")
undo_mod = _load("undo", "narwhal3d/undo.py")
commands = _load("commands", "narwhal3d/commands.py")
preview = _load("preview", "narwhal3d/preview.py")
pickconstraint = _load("pickconstraint", "narwhal3d/pickconstraint.py")
ortho = _load("ortho", "narwhal3d/ortho.py")


class _FileModel:
    """Real ``rhino3dm.File3dm`` document with copy-on-write byte snapshots and revision."""

    def __init__(self):
        self.file = r3.File3dm()
        self._rev = 0

    def object_registry_revision(self):
        return {"revision": self._rev, "owner": 1}

    def add_object(self, geom, name, layer_index=0):
        attrs = r3.ObjectAttributes()
        attrs.Name = name
        attrs.LayerIndex = layer_index
        self.file.Objects.Add(geom, attrs)
        self._rev += 1

    def object_count(self):
        return len(self.file.Objects)

    def snapshot(self):
        return self.file.Encode()

    def restore(self, snap):
        self.file = r3.File3dm.Decode(snap)
        self._rev += 1


class _HostCtx:
    def __init__(self, plane=None):
        self.model = _FileModel()
        self.undo = undo_mod.UndoStack()
        self.plane = plane or cplane.WORLD_TOP
        self._n = 0

    def begin_undo(self, label):
        self.undo.begin(label)

    def end_undo(self):
        return self.undo.end()

    def note_change(self, label=None):
        if not self.undo.enabled or (self.undo.recording and self.undo.captured):
            return False
        implicit = not self.undo.recording
        if implicit:
            self.undo.begin(label or "Change")
        captured = self.undo.capture(self.model.snapshot())
        if implicit:
            self.undo.end()
        return captured

    def undo_last(self):
        rec = self.undo.undo(self.model.snapshot())
        if rec is None:
            return None
        self.model.restore(rec.before)
        return rec.name

    def redo_last(self):
        rec = self.undo.redo(self.model.snapshot())
        if rec is None:
            return None
        self.model.restore(rec.after)
        return rec.name

    def active_cplane(self):
        return self.plane

    def selected_objects(self):
        return []

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if (obj.Attributes.Name or "").lower() == (name or "").lower():
                return obj.Geometry
        return None

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        self._n += 1
        nm = f"{base_name}_{self._n}"
        self.model.add_object(geom, nm, 0 if layer_index is None else layer_index)
        return nm, nm


def _ui_consumers(cmd, ctx):
    """Compile and execute the real UI constraint/axis/size-cursor functions from narwhal3d/ui.py."""
    names = {
        "_command_axis_constraint",
        "_constraint_prompt",
        "_cmd_token",
        "_typed_constraint",
        "_snap_base",
        "apply_ortho",
        "constrain_pick",
        "typed_size_cursor",
        "handle_constraint_line",
    }
    source = ROOT / "narwhal3d" / "ui.py"
    tree = ast.parse(source.read_text(encoding="utf-8"))
    nodes = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in names]
    assert {n.name for n in nodes} == names
    state = types.SimpleNamespace(
        active_command=cmd,
        input_buffer="",
        history=[],
        log=lambda _text: None,
    )
    ns = {
        "commands": commands,
        "pickconstraint": pickconstraint,
        "ortho": ortho,
        "app_state": state,
        "_pick_tokens": itertools.count(),
        "_ortho_on": False,
        "_ortho_angle": 90.0,
        "active_cplane": ctx.active_cplane,
        "active_pane_area": lambda: object(),
        "get_cplane": lambda _area: ctx.plane,
        "selected_display_names": lambda: (),
        "geom_by_name_in_document": ctx.geom_by_name,
        "redraw_cmdbar": lambda: None,
        "_reapply_constraint_preview": lambda _running: None,
    }
    ns["_pick_constraint"] = pickconstraint.PickConstraint()
    exec(compile(ast.Module(body=nodes, type_ignores=[]), str(source), "exec"), ns)
    return ns, state


def _ends(curve):
    return (
        (curve.PointAtStart.X, curve.PointAtStart.Y, curve.PointAtStart.Z),
        (curve.PointAtEnd.X, curve.PointAtEnd.Y, curve.PointAtEnd.Z),
    )


def _new_line_cmd():
    return copy.deepcopy(commands.COMMANDS["line"])


PLANES = (
    ("Top", cplane.WORLD_TOP),
    ("Front", cplane.WORLD_FRONT),
    ("Right", cplane.WORLD_RIGHT),
)


class LineNativeHostTests(unittest.TestCase):
    def _assert_close3(self, a, b, tol=1e-9):
        self.assertLess(math.dist(a, b), tol, f"{a} != {b}")

    def test_plain_and_both_sides_preview_constraint_ortho_across_planes(self):
        for label, plane in PLANES:
            with self.subTest(plane=label):
                ctx = _HostCtx(plane)
                cmd = _new_line_cmd()
                self.assertEqual(cmd.begin(ctx), (None, False))
                self.assertEqual(cmd.step_index, 0)
                self.assertEqual(cmd.args, [])
                self.assertEqual(cmd.steps[0], ("Start of line:", commands.POINT))

                msg, done = cmd.feed("BothSides=Yes", ctx)
                self.assertFalse(done, msg)
                self.assertTrue(cmd.opt["BothSides"])
                self.assertEqual(cmd.steps[0], ("Middle of line:", commands.POINT))
                self.assertTrue(cmd.prompt.startswith("Middle of line "))

                msg, done = cmd.feed("1,2", ctx)
                self.assertFalse(done, msg)
                mid = plane.to_world(1.0, 2.0, 0.0)
                self.assertEqual(cmd.step_index, 1)
                self.assertEqual(len(cmd.args), 1)
                self._assert_close3(cmd.args[0], mid)
                self.assertEqual(cmd.steps[1], ("End of line:", commands.POINT))
                self.assertIsNone(cmd.axis_constraint(plane))

                ui, state = _ui_consumers(cmd, ctx)
                self.assertIsNotNone(ui["_constraint_prompt"](cmd))
                self._assert_close3(ui["_snap_base"](cmd), mid)

                # Armed distance constraint (5) + Ortho in active CPlane
                state.input_buffer = "5"
                ui["_ortho_on"] = True
                raw = plane.to_world(9.0, 4.0, 0.0)
                ortho_pt = ui["apply_ortho"](cmd, raw, object(), False)
                picked = ui["constrain_pick"](cmd, ortho_pt)
                expected_end = plane.to_world(6.0, 2.0, 0.0)
                expected_start = plane.to_world(-4.0, 2.0, 0.0)
                self._assert_close3(picked, expected_end)

                segs = preview.segments("Line", cmd.args, picked, plane, cmd=cmd)
                self.assertEqual(len(segs), 1)
                self._assert_close3(segs[0][0], expected_start)
                self._assert_close3(segs[0][1], expected_end)

                msg, done = cmd.feed(coords.format_world(picked), ctx)
                self.assertTrue(done, msg)
                crv = ctx.geom_by_name("Line_1")
                # bridge.make_line commits the exact line as a degree-1, 2-point NurbsCurve
                # (LineCurve.ToNurbsCurve), never an r3.LineCurve -- assert that real shape.
                self.assertIsInstance(crv, r3.NurbsCurve)
                self.assertEqual((crv.Degree, len(crv.Points)), (1, 2))
                self.assertTrue(crv.IsLinear())
                p1, p2 = _ends(crv)
                self._assert_close3(p1, segs[0][0])
                self._assert_close3(p2, segs[0][1])

    def test_vertical_angled_four_point_bisector_parity_in_top_front_right(self):
        for label, plane in PLANES:
            # 1. Vertical: steps, axis_constraint, typed_size_cursor, off-axis pick preview == commit
            with self.subTest(plane=label, mode="Vertical"):
                ctx = _HostCtx(plane)
                cmd = _new_line_cmd()
                cmd.begin(ctx)
                msg, done = cmd.feed("Vertical", ctx)
                self.assertFalse(done)
                self.assertIn("Vertical mode", msg)
                self.assertEqual(cmd.active_modes(), {"Vertical"})
                self.assertEqual(cmd.steps, [("Start of line:", commands.POINT),
                                             ("End of line:", commands.DISTANCE)])
                cmd.feed("1,2", ctx)
                start = plane.to_world(1.0, 2.0, 0.0)
                self.assertEqual(cmd.step_index, 1)
                self.assertEqual(len(cmd.args), 1)
                self._assert_close3(cmd.args[0], start)

                ui, state = _ui_consumers(cmd, ctx)
                ax = ui["_command_axis_constraint"](cmd, object())
                self.assertIsNotNone(ax)
                self._assert_close3(ax[0], start)
                self._assert_close3(ax[1], plane.zaxis)

                state.input_buffer = "4"
                sized = ui["typed_size_cursor"](cmd, plane.to_world(9.0, 9.0, 0.0), object())
                exp_4 = tuple(start[k] + 4.0 * plane.zaxis[k] for k in range(3))
                self._assert_close3(sized, exp_4)

                # Off-axis world cursor (along CPlane normal by +3.5 plus lateral offset)
                off_axis = tuple(start[k] + 3.5 * plane.zaxis[k] + 2.0 * plane.xaxis[k]
                                 for k in range(3))
                segs = preview.segments("Line", cmd.args, off_axis, plane, cmd=cmd)
                self.assertEqual(len(segs), 1)
                msg, done = cmd.feed(coords.format_world(off_axis), ctx)
                self.assertTrue(done, msg)
                p1, p2 = _ends(ctx.geom_by_name("Line_1"))
                self._assert_close3(p1, segs[0][0])
                self._assert_close3(p2, segs[0][1])
                self._assert_close3(p2, tuple(start[k] + 3.5 * plane.zaxis[k] for k in range(3)))

            # 2. Angled (45 deg): steps, args (including float angle), axis_constraint, preview == commit
            with self.subTest(plane=label, mode="Angled"):
                ctx = _HostCtx(plane)
                cmd = _new_line_cmd()
                cmd.begin(ctx)
                cmd.feed("Angled", ctx)
                self.assertEqual(cmd.active_modes(), {"Angled"})
                self.assertEqual(cmd.steps[2], ("Pivot angle:", commands.NUMBER))
                self.assertEqual(cmd.steps[3], ("End of line:", commands.DISTANCE))
                cmd.feed("0,0", ctx)
                self.assertEqual(cmd.step_index, 1)
                self.assertEqual(len(preview.segments("Line", cmd.args, plane.to_world(4, 0), plane, cmd=cmd)), 1)
                cmd.feed("4,0", ctx)
                self.assertEqual(cmd.step_index, 2)
                self.assertIsNone(cmd.axis_constraint(plane))
                # Step 2 (Pivot angle) draws the settled base line without trailing to cursor.
                self.assertEqual(
                    preview.segments("Line", cmd.args, plane.to_world(9, 9), plane, cmd=cmd),
                    [[plane.to_world(0, 0), plane.to_world(4, 0)]],
                )
                cmd.feed("45", ctx)
                self.assertEqual(cmd.step_index, 3)
                self.assertEqual(cmd.args[2], 45.0)
                ui, state = _ui_consumers(cmd, ctx)
                ax = ui["_command_axis_constraint"](cmd, object())
                self.assertIsNotNone(ax)
                exp_dir = tuple((plane.xaxis[k] + plane.yaxis[k]) * math.sqrt(0.5) for k in range(3))
                self._assert_close3(ax[0], plane.to_world(0, 0))
                self._assert_close3(ax[1], exp_dir)
                state.input_buffer = "2"
                sized = ui["typed_size_cursor"](cmd, plane.to_world(5, 0), object())
                self._assert_close3(sized, tuple(plane.to_world(0, 0)[k] + 2.0 * exp_dir[k] for k in range(3)))

                pick = plane.to_world(2.0, 0.0)
                segs = preview.segments("Line", cmd.args, pick, plane, cmd=cmd)
                self.assertEqual(len(segs), 1)
                msg, done = cmd.feed(coords.format_world(pick), ctx)
                self.assertTrue(done, msg)
                p1, p2 = _ends(ctx.geom_by_name("Line_1"))
                self._assert_close3(p1, segs[0][0])
                self._assert_close3(p2, segs[0][1])
                self._assert_close3(p2, plane.to_world(1.0, 1.0))

            # 3. FourPoint: base direction translated to 3rd point, preview == commit
            with self.subTest(plane=label, mode="FourPoint"):
                ctx = _HostCtx(plane)
                cmd = _new_line_cmd()
                cmd.begin(ctx)
                cmd.feed("FourPoint", ctx)
                self.assertEqual(cmd.active_modes(), {"FourPoint"})
                cmd.feed("0,0", ctx)
                cmd.feed("4,0", ctx)
                self.assertEqual(cmd.step_index, 2)
                self.assertEqual(
                    preview.segments("Line", cmd.args, plane.to_world(9, 9), plane, cmd=cmd),
                    [[plane.to_world(0, 0), plane.to_world(4, 0)]],
                )
                cmd.feed("1,2", ctx)
                self.assertEqual(cmd.step_index, 3)
                ui, state = _ui_consumers(cmd, ctx)
                ax = ui["_command_axis_constraint"](cmd, object())
                self.assertIsNotNone(ax)
                self._assert_close3(ax[0], plane.to_world(1, 2))
                self._assert_close3(ax[1], plane.xaxis)
                state.input_buffer = "6"
                self._assert_close3(
                    ui["typed_size_cursor"](cmd, plane.to_world(0, 0), object()),
                    plane.to_world(7, 2),
                )

                pick = plane.to_world(7.0, 5.0)
                segs = preview.segments("Line", cmd.args, pick, plane, cmd=cmd)
                self.assertEqual(len(segs), 1)
                msg, done = cmd.feed(coords.format_world(pick), ctx)
                self.assertTrue(done, msg)
                p1, p2 = _ends(ctx.geom_by_name("Line_1"))
                self._assert_close3(p1, segs[0][0])
                self._assert_close3(p2, segs[0][1])
                self._assert_close3(p1, plane.to_world(1.0, 2.0))
                self._assert_close3(p2, plane.to_world(7.0, 2.0))

            # 4. Bisector: angle arms preview at step 2, bisector axis & preview == commit at step 3
            with self.subTest(plane=label, mode="Bisector"):
                ctx = _HostCtx(plane)
                cmd = _new_line_cmd()
                cmd.begin(ctx)
                cmd.feed("Bisector", ctx)
                self.assertEqual(cmd.active_modes(), {"Bisector"})
                cmd.feed("0,0", ctx)
                cmd.feed("2,0", ctx)
                self.assertEqual(cmd.step_index, 2)
                segs2 = preview.segments("Line", cmd.args, plane.to_world(0, 2), plane, cmd=cmd)
                self.assertEqual(segs2, [
                    [plane.to_world(0, 0), plane.to_world(2, 0)],
                    [plane.to_world(0, 0), plane.to_world(0, 2)],
                ])
                cmd.feed("0,2", ctx)
                self.assertEqual(cmd.step_index, 3)
                ui, state = _ui_consumers(cmd, ctx)
                ax = ui["_command_axis_constraint"](cmd, object())
                self.assertIsNotNone(ax)
                exp_dir = tuple((plane.xaxis[k] + plane.yaxis[k]) * math.sqrt(0.5) for k in range(3))
                self._assert_close3(ax[0], plane.to_world(0, 0))
                self._assert_close3(ax[1], exp_dir)
                state.input_buffer = "3"
                self._assert_close3(
                    ui["typed_size_cursor"](cmd, plane.to_world(0, 0), object()),
                    tuple(plane.to_world(0, 0)[k] + 3.0 * exp_dir[k] for k in range(3)),
                )

                pick = plane.to_world(3.0, 3.0)
                segs = preview.segments("Line", cmd.args, pick, plane, cmd=cmd)
                self.assertEqual(len(segs), 1)
                msg, done = cmd.feed(coords.format_world(pick), ctx)
                self.assertTrue(done, msg)
                p1, p2 = _ends(ctx.geom_by_name("Line_1"))
                self._assert_close3(p1, segs[0][0])
                self._assert_close3(p2, segs[0][1])
                self._assert_close3(p2, plane.to_world(3.0, 3.0))

    def test_zero_length_reprompt_cancel_undo_redo_and_3dm_reload(self):
        ctx = _HostCtx(cplane.WORLD_FRONT)
        cmd = _new_line_cmd()
        cmd.begin(ctx)
        cmd.feed("BothSides=Yes", ctx)
        cmd.feed("FourPoint", ctx)
        cmd.feed("0,0", ctx)
        cmd.feed("4,0", ctx)
        cmd.feed("1,2", ctx)
        # Zero-length end re-prompts silently without losing step_index, args, or axis_constraint
        msg, done = cmd.feed("0", ctx)
        self.assertFalse(done)
        self.assertIsNone(msg)
        self.assertEqual(cmd.step_index, 3)
        self.assertEqual(len(cmd.args), 3)
        self.assertIsNotNone(cmd.axis_constraint(ctx.plane))
        # Cancel mid-command leaves document and Undo untouched
        msg_cancel, done_cancel = cmd.feed("", ctx)
        self.assertTrue(done_cancel)
        self.assertEqual(msg_cancel, "Line cancelled")
        self.assertEqual(ctx.model.object_count(), 0)
        self.assertEqual(ctx.undo.undo_names(), [])

        # Complete Vertical in Front with BothSides -> single Undo, Redo, and .3dm reload
        cmd2 = _new_line_cmd()
        cmd2.begin(ctx)
        cmd2.feed("BothSides=Yes", ctx)
        cmd2.feed("Vertical", ctx)
        cmd2.feed("1,2", ctx)
        msg, done = cmd2.feed("3", ctx)
        self.assertTrue(done, msg)
        self.assertEqual(ctx.model.object_count(), 1)
        self.assertEqual(ctx.undo.undo_names(), ["Line"])
        crv = ctx.geom_by_name("Line_1")
        p1, p2 = _ends(crv)
        self._assert_close3(p1, (1.0, 3.0, 2.0))
        self._assert_close3(p2, (1.0, -3.0, 2.0))

        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / "line_native.3dm")
            self.assertTrue(ctx.model.file.Write(path, 7))
            reloaded = r3.File3dm.Read(path)
            self.assertEqual(len(reloaded.Objects), 1)
            rp1, rp2 = _ends(reloaded.Objects[0].Geometry)
            self._assert_close3(rp1, (1.0, 3.0, 2.0))
            self._assert_close3(rp2, (1.0, -3.0, 2.0))

        self.assertEqual(ctx.undo_last(), "Line")
        self.assertEqual(ctx.model.object_count(), 0)
        self.assertEqual(ctx.redo_last(), "Line")
        self.assertEqual(ctx.model.object_count(), 1)

    def test_compat_handoff_and_retired_python_mode_policy_absent(self):
        ctx = _HostCtx(cplane.WORLD_TOP)
        ctx.model.add_object(bridge.make_line((0, 0, 0), (10, 0, 0)), "Rail", 0)
        cmd = _new_line_cmd()
        cmd.begin(ctx)
        cmd.feed("BothSides=Yes", ctx)
        cmd.feed("Normal", ctx)
        self.assertTrue(cmd._compat_mode)
        self.assertIsNone(cmd._native)
        cmd.feed("2,0.1,0", ctx)
        msg, done = cmd.feed("3", ctx)
        self.assertTrue(done, msg)
        p1, p2 = _ends(ctx.geom_by_name("Line_1"))
        self._assert_close3(p1, (2.0, -3.0, 0.0))
        self._assert_close3(p2, (2.0, 3.0, 0.0))

        # Mode switch after start point is refused natively without leaving native session.
        cmd2 = _new_line_cmd()
        cmd2.begin(ctx)
        cmd2.feed("0,0,0", ctx)
        msg, done = cmd2.feed("Vertical", ctx)
        self.assertFalse(done)
        self.assertEqual(msg, "Line: Vertical is chosen before the start point")
        self.assertIsNotNone(cmd2._native)
        cmd2.feed("", ctx)

        # Retired Python twins and mode steps are absent.
        self.assertEqual(set(commands.LineCmd._MODE_STEPS), {"Normal", "Extension"})
        for retired in ("on_option_set", "_sync_middle_prompt", "_normal"):
            self.assertNotIn(retired, commands.LineCmd.__dict__, retired)


if __name__ == "__main__":
    unittest.main(verbosity=2)
