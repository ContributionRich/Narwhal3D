"""Host command, group, Undo/Redo, save/reload, and native ABI tests for `Distribute` (#357)."""
from __future__ import annotations

import importlib.util
import math
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules["narwhal3d"] = _pkg


def _load(name, rel):
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
analysis = _load("narwhal3d.analysis", "narwhal3d/analysis.py")
bounding_boxes = _load("narwhal3d.bounding_boxes", "narwhal3d/bounding_boxes.py")
model = _load("narwhal3d.model", "narwhal3d/model.py")
_load("narwhal3d.options", "narwhal3d/options.py")
commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

bridge.set_matrix_world = lambda ob, matrix: setattr(ob, "matrix_world", matrix)
from narwhal3d import kernel  # noqa: E402
from narwhal3d.kernel import occt_backend as ob  # noqa: E402


class _FakeObj:
    def __init__(self, name):
        self.name = name


class _File3dmModel:
    """Real `r3.File3dm` wrapper used only when the Linux document observer is absent."""

    def __init__(self):
        self.file = r3.File3dm()

    def add_object(self, geom, name, layer_index=0, attributes=None):
        attrs = attributes if attributes is not None else r3.ObjectAttributes()
        attrs.Name = name
        attrs.LayerIndex = layer_index
        return self.file.Objects.Add(geom, attrs)

    def object_id_by_name(self, name):
        low = (name or "").lower()
        for o in self.file.Objects:
            if (o.Attributes.Name or "").lower() == low:
                return o.Attributes.Id
        return None

    def replace_geometry(self, obj_id, new_geom):
        old = self.file.Objects.FindId(obj_id)
        if old is None:
            return
        attrs = old.Attributes.Duplicate()
        self.file.Objects.Delete(obj_id)
        self.file.Objects.Add(new_geom, attrs)

    def save(self, path):
        self.file.Write(path, 7)

    def snapshot_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "snap.3dm")
            self.file.Write(path, 7)
            with open(path, "rb") as fh:
                return fh.read()

    def restore_bytes(self, data):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "snap.3dm")
            with open(path, "wb") as fh:
                fh.write(data)
            self.file = r3.File3dm.Read(path)


class _SnapshotUndo:
    """Single-step Undo/Redo over real `r3.File3dm` snapshots when observer is absent."""

    def __init__(self, mdl):
        self._mdl = mdl
        self._past = []
        self._future = []
        self._open = None
        self._depth = 0

    def begin(self, label):
        self._depth += 1
        if self._depth == 1:
            self._open = [label, None]

    def note_change(self, label="Change"):
        if self._open is not None and self._open[1] is None:
            self._open[1] = self._mdl.snapshot_bytes()

    def end(self):
        if self._depth == 0:
            return
        self._depth -= 1
        if self._depth == 0:
            if self._open is not None and self._open[1] is not None:
                self._past.append((self._open[0], self._open[1]))
                self._future.clear()
            self._open = None

    def abandon(self):
        self._depth = 0
        self._open = None

    @property
    def can_undo(self):
        return bool(self._past)

    @property
    def can_redo(self):
        return bool(self._future)

    def undo(self):
        if not self._past:
            return None
        label, before = self._past.pop()
        self._future.append((label, self._mdl.snapshot_bytes()))
        self._mdl.restore_bytes(before)
        return label

    def redo(self):
        if not self._future:
            return None
        label, after = self._future.pop()
        self._past.append((label, self._mdl.snapshot_bytes()))
        self._mdl.restore_bytes(after)
        return label


class _UndoCtx:
    """Minimal headless command context with real UndoStack (or File3dm snapshot fallback)."""

    def __init__(self, plane=None):
        try:
            self.model = model.NarwhalModel()
            self.undo = model.UndoStack(self.model)
        except Exception:  # noqa: BLE001
            self.model = _File3dmModel()
            self.undo = _SnapshotUndo(self.model)
        self.plane = plane
        self.sel = []
        self._n = 0

    def add(self, geom, name, select=True):
        self.model.add_object(geom, name, 0)
        if select:
            self.sel.append(name)

    def add_geometry(self, geom, base_name, layer_index=None, attributes=None):
        self._n += 1
        nm = f"{base_name}_{self._n}"
        self.model.add_object(geom, nm, 0, attributes=attributes)
        return nm, nm

    def selected_objects(self):
        return [_FakeObj(n) for n in self.sel]

    def select_by_names(self, names):
        self.sel = list(names)
        return names

    def geom_by_name(self, name):
        for o in self.model.file.Objects:
            if (o.Attributes.Name or "").lower() == name.lower():
                return o.Geometry
        return None

    def object_by_name(self, name):
        return None

    def begin_undo(self, name):
        self.undo.begin(name)

    def end_undo(self):
        self.undo.end()

    def note_change(self, label=None):
        self.undo.note_change(label or "Change")

    def undo_last(self):
        return self.undo.undo()

    def redo_last(self):
        return self.undo.redo()

    def active_cplane(self):
        return self.plane


def _run(ctx, key, lines):
    proto = commands.COMMANDS.get(key)
    if proto is None:
        return None, "(no such command)", True
    cmd = type(proto)()
    msg, done = cmd.begin(ctx)
    if done:
        return cmd, msg, done
    for line in lines:
        msg, done = cmd.feed(line, ctx)
        if done:
            break
    return cmd, msg, done


def _bbox(ctx, name):
    geom = ctx.geom_by_name(name)
    assert geom is not None, f"missing object {name!r}"
    lo, hi = analysis.bounding_box(geom)
    return (float(lo.X), float(lo.Y), float(lo.Z)), (float(hi.X), float(hi.Y), float(hi.Z))


def _box_geom(x0, y0, z0, dx=1.0, dy=1.0, dz=1.0):
    geom = bridge.make_box((x0, y0, 0.0), (x0 + dx, y0 + dy, 0.0), dz)
    if z0 != 0.0:
        geom = bridge.transform_geometry(geom, r3.Transform.Translation(0.0, 0.0, float(z0)))
    return geom


class DistributeNativeTests(unittest.TestCase):
    def setUp(self):
        bounding_boxes._reset_for_tests()

    def test_native_distribute_center_gap_and_groups(self):
        frame = cplane.CPlane()
        boxes = [
            ((0.0, 0.0, 0.0), (2.0, 1.0, 1.0)),
            ((3.0, 0.0, 0.0), (4.0, 1.0, 1.0)),
            ((10.0, 0.0, 0.0), (14.0, 1.0, 1.0)),
        ]
        deltas_c, units_c = bounding_boxes.distribute_offsets(
            boxes, [[], [], []], frame, "XAxis", mode="Center"
        )
        self.assertEqual(units_c, 3)
        self.assertAlmostEqual(deltas_c[0][0], 0.0, places=12)
        self.assertAlmostEqual(deltas_c[1][0], 3.0, places=12)
        self.assertAlmostEqual(deltas_c[2][0], 0.0, places=12)

        deltas_g, units_g = bounding_boxes.distribute_offsets(
            boxes, [[], [], []], frame, "XAxis", mode="Gap"
        )
        self.assertEqual(units_g, 3)
        self.assertAlmostEqual(deltas_g[1][0], 2.5, places=12)

    def test_native_distribute_fail_closed_when_library_missing(self):
        frame = cplane.CPlane()
        boxes = [
            ((0.0, 0.0, 0.0), (1.0, 1.0, 1.0)),
            ((2.0, 0.0, 0.0), (3.0, 1.0, 1.0)),
            ((10.0, 0.0, 0.0), (11.0, 1.0, 1.0)),
        ]
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": "/nonexistent/narwhal_pure_core.bin"}):
            bounding_boxes._reset_for_tests()
            with self.assertRaises(bounding_boxes.NativeBoundingBoxError):
                bounding_boxes.distribute_offsets(boxes, [[], [], []], frame, "XAxis", mode="Gap")
        bounding_boxes._reset_for_tests()


class DistributeCommandTests(unittest.TestCase):
    def test_registered_in_commands(self):
        self.assertIn("distribute", commands.COMMANDS)

    def test_center_and_gap_command_with_unsorted_asymmetric_boxes(self):
        # Exercises command wiring, unsorted selection, and Mode=Center vs Mode=Gap
        # (pure spacing math cases live in native/pure_core/src/distribute.rs).
        for mode, expected_lo in (("Center", 6.0), ("Gap", 5.5)):
            ctx = _UndoCtx()
            ctx.add(_box_geom(10.0, 0.0, 0.0, dx=4.0), "C")
            ctx.add(_box_geom(0.0, 0.0, 0.0, dx=2.0), "A")
            ctx.add(_box_geom(3.0, 0.0, 0.0, dx=1.0), "B")
            _, msg, done = _run(ctx, "distribute", [f"Mode={mode}", "XAxis"])
            self.assertTrue(done, msg)
            self.assertAlmostEqual(_bbox(ctx, "A")[0][0], 0.0, places=9)
            self.assertAlmostEqual(_bbox(ctx, "B")[0][0], expected_lo, places=9)
            self.assertAlmostEqual(_bbox(ctx, "C")[0][0], 10.0, places=9)

    def test_group_of_two_boxes_moves_as_one_object(self):
        ctx = _UndoCtx()
        ctx.add(_box_geom(0.0, 0.0, 0.0), "Left")
        ctx.add(_box_geom(2.0, 0.0, 0.0), "G1")
        ctx.add(_box_geom(3.5, 1.0, 0.0), "G2")
        ctx.add(_box_geom(12.0, 0.0, 0.0), "Right")

        # Group G1 and G2 into one document group.
        ctx.select_by_names(["G1", "G2"])
        _, gmsg, gdone = _run(ctx, "group", [])
        self.assertTrue(gdone, gmsg)

        # Select Left, G1 (group expands to G2 too), and Right -> 3 units.
        ctx.select_by_names(["Left", "G1", "Right"])
        _, msg, done = _run(ctx, "distribute", ["Mode=Gap", "XAxis"])
        self.assertTrue(done, msg)

        # Union of G1[2..3] and G2[3.5..4.5] is [2..4.5] (width 2.5).
        # Free span = 12 - 1 - 2.5 = 8.5 -> gap = 4.25 -> target lo = 5.25 (delta +3.25).
        g1_lo, _ = _bbox(ctx, "G1")
        g2_lo, _ = _bbox(ctx, "G2")
        self.assertAlmostEqual(g1_lo[0], 5.25, places=9)
        self.assertAlmostEqual(g2_lo[0], 6.75, places=9)
        # Relative offset preserved in all axes.
        self.assertAlmostEqual(g2_lo[0] - g1_lo[0], 1.5, places=9)
        self.assertAlmostEqual(g2_lo[1] - g1_lo[1], 1.0, places=9)
        self.assertAlmostEqual(_bbox(ctx, "Left")[0][0], 0.0, places=9)
        self.assertAlmostEqual(_bbox(ctx, "Right")[0][0], 12.0, places=9)

    def test_yaxis_zaxis_and_rotated_cplane(self):
        s = math.sqrt(0.5)
        plane = cplane.CPlane(origin=(0.0, 0.0, 0.0), xaxis=(s, s, 0.0), yaxis=(-s, s, 0.0))
        ctx = _UndoCtx(plane=plane)
        ctx.add(bridge.make_point((0.0, 0.0, 0.0)), "P0")
        ctx.add(bridge.make_point((2.0 * s, 2.0 * s, 0.0)), "P1")
        ctx.add(bridge.make_point((10.0 * s, 10.0 * s, 0.0)), "P2")
        _, msg, done = _run(ctx, "distribute", ["Mode=Center", "XAxis"])
        self.assertTrue(done, msg)
        lo1, _ = _bbox(ctx, "P1")
        self.assertAlmostEqual(lo1[0], 5.0 * s, places=9)
        self.assertAlmostEqual(lo1[1], 5.0 * s, places=9)
        self.assertAlmostEqual(lo1[2], 0.0, places=9)

        # YAxis and ZAxis in world plane
        ctx_y = _UndoCtx()
        ctx_y.add(_box_geom(0.0, 0.0, 0.0), "Y0")
        ctx_y.add(_box_geom(0.0, 2.0, 0.0), "Y1")
        ctx_y.add(_box_geom(0.0, 10.0, 0.0), "Y2")
        _, msg_y, done_y = _run(ctx_y, "distribute", ["Mode=Center", "YAxis"])
        self.assertTrue(done_y, msg_y)
        self.assertAlmostEqual(_bbox(ctx_y, "Y1")[0][1], 5.0, places=9)

        ctx_z = _UndoCtx()
        ctx_z.add(_box_geom(0.0, 0.0, 0.0), "Z0")
        ctx_z.add(_box_geom(0.0, 0.0, 1.0), "Z1")
        ctx_z.add(_box_geom(0.0, 0.0, 10.0), "Z2")
        _, msg_z, done_z = _run(ctx_z, "distribute", ["Mode=Center", "ZAxis"])
        self.assertTrue(done_z, msg_z)
        self.assertAlmostEqual(_bbox(ctx_z, "Z1")[0][2], 5.0, places=9)

    def test_cylinder_analytic_master_preserved_audit_gate_5(self):
        if not ob.available():
            self.skipTest("OCCT backend unavailable in this environment")
        ctx = _UndoCtx()
        ctx.add(_box_geom(0.0, 0.0, 0.0), "A")
        cyl = bridge.make_cylinder((2.0, 0.5, 0.0), 0.5, 2.0)
        if kernel.master_of(cyl) is None:
            from OCP.BRepPrimAPI import BRepPrimAPI_MakeCylinder
            from OCP.gp import gp_Ax2, gp_Dir, gp_Pnt
            shape = BRepPrimAPI_MakeCylinder(
                gp_Ax2(gp_Pnt(2.0, 0.5, 0.0), gp_Dir(0.0, 0.0, 1.0)), 0.5, 2.0
            ).Shape()
            kernel.register_master(cyl, shape)
        ctx.add(cyl, "Cyl")
        ctx.add(_box_geom(10.0, 0.0, 0.0), "C")
        _, msg, done = _run(ctx, "distribute", ["Mode=Center", "XAxis"])
        self.assertTrue(done, msg)

        geom = ctx.geom_by_name("Cyl")
        master = kernel.master_of(geom)
        self.assertIsNotNone(master, "cylinder must retain an analytic OCCT master")
        lo, hi = analysis.bounding_box(geom)
        # Box A center=0.5, Box C center=10.5 -> Cyl center moves from 2.0 to 5.5 (x in [5.0, 6.0]).
        self.assertAlmostEqual(0.5 * (lo.X + hi.X), 5.5, places=6)
        self.assertAlmostEqual(lo.X, 5.0, places=6)
        self.assertAlmostEqual(hi.X, 6.0, places=6)
        mlo, mhi = ob.tight_bbox(master)
        self.assertAlmostEqual(mlo[0], 5.0, places=6)
        self.assertAlmostEqual(mhi[0], 6.0, places=6)
        kinds = {}
        for kind, _area in ob.face_summary_list(master):
            kinds[kind] = kinds.get(kind, 0) + 1
        self.assertEqual(kinds, {"CYLINDER": 1, "PLANE": 2})

    def test_refusals_leave_document_unchanged(self):
        # 1. Fewer than 3 standalone objects
        ctx2 = _UndoCtx()
        ctx2.add(_box_geom(0.0, 0.0, 0.0), "A")
        ctx2.add(_box_geom(5.0, 0.0, 0.0), "B")
        _, msg, done = _run(ctx2, "distribute", ["XAxis"])
        self.assertTrue(done)
        self.assertIn("at least 3", msg)
        self.assertAlmostEqual(_bbox(ctx2, "B")[0][0], 5.0, places=9)

        # 2. Group of 2 + 1 standalone = 2 units -> refused
        ctx_g = _UndoCtx()
        ctx_g.add(_box_geom(0.0, 0.0, 0.0), "G1")
        ctx_g.add(_box_geom(2.0, 0.0, 0.0), "G2")
        ctx_g.add(_box_geom(10.0, 0.0, 0.0), "S")
        ctx_g.select_by_names(["G1", "G2"])
        _run(ctx_g, "group", [])
        ctx_g.select_by_names(["G1", "G2", "S"])
        _, msg_g, done_g = _run(ctx_g, "distribute", ["XAxis"])
        self.assertTrue(done_g)
        self.assertIn("at least 3", msg_g)
        self.assertAlmostEqual(_bbox(ctx_g, "G2")[0][0], 2.0, places=9)

        # 3. Direction pick (option and point) and Spacing=Distance refuse by name
        for inputs, expected_token in (
            (["Direction"], "Direction"),
            (["0,0,0"], "Direction"),
            (["Spacing=Distance"], "Spacing=Distance"),
        ):
            ctx = _UndoCtx()
            ctx.add(_box_geom(0.0, 0.0, 0.0), "B1")
            ctx.add(_box_geom(1.5, 0.0, 0.0), "B2")
            ctx.add(_box_geom(10.0, 0.0, 0.0), "B3")
            _, msg_r, done_r = _run(ctx, "distribute", inputs)
            self.assertTrue(done_r, f"expected refusal for {inputs}: {msg_r!r}")
            self.assertIn("not implemented yet", msg_r)
            self.assertIn(expected_token, msg_r)
            self.assertAlmostEqual(_bbox(ctx, "B2")[0][0], 1.5, places=9)

    def test_single_undo_redo_and_save_reload(self):
        ctx = _UndoCtx()
        ctx.add(_box_geom(0.0, 0.0, 0.0), "B1")
        ctx.add(_box_geom(1.5, 0.0, 0.0), "B2")
        ctx.add(_box_geom(3.0, 0.0, 0.0), "B3")
        ctx.add(_box_geom(10.0, 0.0, 0.0), "B4")
        _, msg, done = _run(ctx, "distribute", ["Mode=Center", "XAxis"])
        self.assertTrue(done, msg)
        b2_after = _bbox(ctx, "B2")[0][0]
        b3_after = _bbox(ctx, "B3")[0][0]
        self.assertAlmostEqual(b2_after, 10.0 / 3.0, places=9)
        self.assertAlmostEqual(b3_after, 20.0 / 3.0, places=9)

        # One Undo restores ALL moved objects.
        _, umsg, _ = _run(ctx, "undo", [])
        self.assertIn("Undo", umsg)
        self.assertAlmostEqual(_bbox(ctx, "B2")[0][0], 1.5, places=9)
        self.assertAlmostEqual(_bbox(ctx, "B3")[0][0], 3.0, places=9)

        # One Redo reapplies ALL moves.
        _, rmsg, _ = _run(ctx, "redo", [])
        self.assertIn("Redo", rmsg)
        self.assertAlmostEqual(_bbox(ctx, "B2")[0][0], b2_after, places=9)
        self.assertAlmostEqual(_bbox(ctx, "B3")[0][0], b3_after, places=9)

        # Save and reload preserves distributed positions.
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "distributed.3dm")
            ctx.model.save(path)
            reloaded = r3.File3dm.Read(path)
            self.assertIsNotNone(reloaded)
            by_name = {o.Attributes.Name: o.Geometry for o in reloaded.Objects}
            bb2 = by_name["B2"].GetBoundingBox()
            bb3 = by_name["B3"].GetBoundingBox()
            self.assertAlmostEqual(bb2.Min.X, b2_after, places=6)
            self.assertAlmostEqual(bb3.Min.X, b3_after, places=6)


if __name__ == "__main__":
    unittest.main(verbosity=2)
