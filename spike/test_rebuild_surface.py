#!/usr/bin/env python3
"""Host tests for surface Rebuild (issue #460): U/V point count and degree.

Exercises the real Rust C ABI (`narwhal_pure_core_rebuild_surface_v1`),
`narwhal3d.rebuild.rebuild_surface`, `narwhal3d.commands.RebuildCmd`, Undo/Redo,
refusals by name, and `.3dm` save/reload round-trip using real `rhino3dm`.
"""
from __future__ import annotations

import math
import os
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import rhino3dm as r3

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import bridge, commands, native_rebuild, rebuild  # noqa: E402


def _make_bicubic_plane():
    """4x4 degree-3 plane lying on z = 0.3*x - 0.2*y + 1.5."""
    srf = r3.NurbsSurface.Create(3, False, 4, 4, 4, 4)
    for i in range(4):
        for j in range(4):
            x = i * 3.0
            y = j * 2.0
            z = 0.3 * x - 0.2 * y + 1.5
            srf.Points[i, j] = r3.Point4d(x, y, z, 1.0)
    for k, val in enumerate((0.0, 0.0, 0.0, 1.0, 1.0, 1.0)):
        srf.KnotsU[k] = val
        srf.KnotsV[k] = val
    assert srf.IsValid
    return srf


def _make_cylinder_patch(radius=5.0, height=10.0):
    """Exact 180-degree untrimmed rational NURBS cylinder patch (U: arc, V: height)."""
    w = math.sqrt(0.5)
    arc = (
        (radius, 0.0, 1.0),
        (radius * w, radius * w, w),
        (0.0, radius, 1.0),
        (-radius * w, radius * w, w),
        (-radius, 0.0, 1.0),
    )
    srf = r3.NurbsSurface.Create(3, True, 3, 2, 5, 2)
    for i, (wx, wy, wt) in enumerate(arc):
        srf.Points[i, 0] = r3.Point4d(wx, wy, 0.0, wt)
        srf.Points[i, 1] = r3.Point4d(wx, wy, height * wt, wt)
    for k, val in enumerate((0.0, 0.0, 0.5, 0.5, 1.0, 1.0)):
        srf.KnotsU[k] = val
    srf.KnotsV[0] = 0.0
    srf.KnotsV[1] = 1.0
    assert srf.IsValid
    return srf


def _make_full_cylinder_surface(radius=5.0, height=10.0):
    """Exact 360-degree closed-U untrimmed rational NURBS cylinder wall."""
    cyl = r3.Cylinder(r3.Circle(radius), height)
    srf = cyl.ToNurbsSurface()
    assert srf is not None and srf.IsValid and srf.IsClosed(0)
    return srf


def _independent_cylinder_50x50_deviation(srf, radius=5.0, height=10.0):
    """Independent 50x50 grid distance from `srf` to the exact cylinder wall."""
    du, dv = srf.Domain(0), srf.Domain(1)
    nu = 50 if srf.IsClosed(0) else 51
    nv = 50 if srf.IsClosed(1) else 51
    worst = 0.0
    for i in range(nu):
        u = du.T0 + (du.T1 - du.T0) * (i / 50.0)
        for j in range(nv):
            v = dv.T0 + (dv.T1 - dv.T0) * (j / 50.0)
            pt = srf.PointAt(u, v)
            radial = abs(math.hypot(pt.X, pt.Y) - radius)
            dz = -pt.Z if pt.Z < 0.0 else (pt.Z - height if pt.Z > height else 0.0)
            worst = max(worst, math.hypot(radial, dz))
    return worst


class _DocModel:
    """Minimal real File3dm document backing a headless NarwhalContext."""

    def __init__(self):
        self.file = r3.File3dm()
        layer = r3.Layer()
        layer.Name = "Default"
        self.file.Layers.Add(layer)

    def add_object(self, geom, name, layer_index=0):
        attrs = r3.ObjectAttributes()
        attrs.Name = name
        attrs.LayerIndex = layer_index
        if isinstance(geom, r3.Brep):
            return self.file.Objects.AddBrep(geom, attrs)
        if isinstance(geom, r3.Surface):
            return self.file.Objects.AddSurface(geom, attrs)
        if isinstance(geom, r3.Curve):
            return self.file.Objects.AddCurve(geom, attrs)
        if isinstance(geom, r3.Extrusion):
            return self.file.Objects.AddExtrusion(geom, attrs)
        raise TypeError(f"unsupported test geometry: {type(geom).__name__}")

    def object_id_by_name(self, name):
        for obj in self.file.Objects:
            if (obj.Attributes.Name or "").lower() == (name or "").lower():
                return obj.Attributes.Id
        return None

    def remove_object(self, oid):
        self.file.Objects.Delete(oid)

    def snapshot(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "snap.3dm")
            self.file.Write(path, 7)
            return Path(path).read_bytes()

    def restore(self, raw):
        self.file = r3.File3dm.FromByteArray(raw)


class _UndoStack:
    def __init__(self):
        self._undo = []
        self._redo = []

    def push(self, label, before, after):
        self._undo.append((label, before, after))
        self._redo.clear()

    def undo_names(self):
        return [label for label, _b, _a in self._undo]

    def pop_undo(self):
        item = self._undo.pop()
        self._redo.append(item)
        return item

    def pop_redo(self):
        item = self._redo.pop()
        self._undo.append(item)
        return item


class _HeadlessCtx(commands.NarwhalContext):
    """Real NarwhalContext with snapshot-backed single-step Undo/Redo (no Blender)."""

    def __init__(self):
        self.model = _DocModel()
        self.undo = _UndoStack()
        self._changed = False
        self._change_label = None
        self._counter = 0

    def note_change(self, label="Edit"):
        self._changed = True
        self._change_label = label

    def object_by_name(self, name):
        return None

    def geom_by_name(self, name):
        for obj in self.model.file.Objects:
            if (obj.Attributes.Name or "").lower() == (name or "").lower():
                return obj.Geometry
        return None

    def add_geometry(self, geometry, base_name, layer_index=None):
        self.note_change("Rebuild")
        self._counter += 1
        name = f"{base_name}_{self._counter:03d}"
        oid = self.model.add_object(geometry, name, 0 if layer_index is None else layer_index)
        return oid, name

    def run_recorded(self, cmd):
        before = self.model.snapshot()
        self._changed = False
        msg, done = cmd.execute(self)
        if self._changed:
            self.undo.push(cmd.name, before, self.model.snapshot())
        return msg, done

    def undo_last(self):
        label, before, _after = self.undo.pop_undo()
        self.model.restore(before)
        return label

    def redo_last(self):
        label, _before, after = self.undo.pop_redo()
        self.model.restore(after)
        return label


class SurfaceRebuildTests(unittest.TestCase):
    def test_bicubic_plane_4x4_to_6x6_deg3_stays_on_plane_within_1e_12(self):
        plane = _make_bicubic_plane()
        out, info = rebuild.rebuild_surface(plane, 6, 3, 6, 3)
        self.assertTrue(out.IsValid)
        self.assertEqual((out.Points.CountU, out.Points.CountV), (6, 6))
        self.assertEqual((out.Degree(0), out.Degree(1)), (3, 3))
        self.assertLess(info["deviation"], 1e-12)
        du, dv = out.Domain(0), out.Domain(1)
        worst = 0.0
        for i in range(26):
            u = du.T0 + (du.T1 - du.T0) * (i / 25.0)
            for j in range(26):
                v = dv.T0 + (dv.T1 - dv.T0) * (j / 25.0)
                pt = out.PointAt(u, v)
                expected_z = 0.3 * pt.X - 0.2 * pt.Y + 1.5
                worst = max(worst, abs(pt.Z - expected_z))
        self.assertLess(worst, 1e-12, f"plane drift {worst} exceeded 1e-12")

    def test_cylinder_patch_12x4_deg3_deviation_matches_independent_50x50(self):
        patch_srf = _make_cylinder_patch(radius=5.0, height=10.0)
        out, info = rebuild.rebuild_surface(patch_srf, 12, 3, 4, 3)
        self.assertTrue(out.IsValid)
        self.assertEqual((out.Points.CountU, out.Points.CountV), (12, 4))
        self.assertEqual((out.Degree(0), out.Degree(1)), (3, 3))
        indep = _independent_cylinder_50x50_deviation(out, radius=5.0, height=10.0)
        self.assertGreater(indep, 0.0)
        self.assertLess(indep, 1e-3)
        rel = abs(info["deviation"] - indep) / indep
        self.assertLessEqual(
            rel, 0.05,
            f"reported {info['deviation']:e} vs independent 50x50 {indep:e} ({rel * 100:.2f}%)",
        )

    def test_closed_cylinder_12x4_deg3_wraps_periodic_and_matches_50x50(self):
        cyl = _make_full_cylinder_surface(radius=5.0, height=10.0)
        out, info = rebuild.rebuild_surface(cyl, 12, 3, 4, 3)
        self.assertTrue(out.IsValid)
        self.assertTrue(out.IsClosed(0))
        self.assertEqual((out.Points.CountU, out.Points.CountV), (15, 4))
        self.assertEqual((out.Degree(0), out.Degree(1)), (3, 3))
        indep = _independent_cylinder_50x50_deviation(out, radius=5.0, height=10.0)
        self.assertGreater(indep, 0.0)
        rel = abs(info["deviation"] - indep) / indep
        self.assertLessEqual(
            rel, 0.05,
            f"closed cylinder {info['deviation']:e} vs independent {indep:e} ({rel * 100:.2f}%)",
        )

    def test_point_count_auto_raises_to_degree_plus_one(self):
        plane = _make_bicubic_plane()
        out, info = rebuild.rebuild_surface(plane, 3, 5, 2, 4)
        self.assertEqual((info["point_count_u"], info["degree_u"]), (6, 5))
        self.assertEqual((info["point_count_v"], info["degree_v"]), (5, 4))
        self.assertEqual((out.Points.CountU, out.Points.CountV), (6, 5))
        self.assertEqual((out.Degree(0), out.Degree(1)), (5, 4))

        cmd = commands.RebuildCmd()
        opt_by_name = {o.name: o for o in cmd.options}
        cmd.opt["PointCountU"] = 3
        cmd.on_option_set(opt_by_name["PointCountU"], 3, None)
        cmd.opt["DegreeU"] = 5
        msg, _done = cmd.on_option_set(opt_by_name["DegreeU"], 5, None)
        self.assertEqual((cmd.opt["PointCountU"], cmd.opt["DegreeU"]), (6, 5))
        self.assertIn("kept automatically", msg)

        cmd.opt["DegreeV"] = 4
        cmd.on_option_set(opt_by_name["DegreeV"], 4, None)
        cmd.opt["PointCountV"] = 3
        cmd.on_option_set(opt_by_name["PointCountV"], 3, None)
        self.assertEqual((cmd.opt["PointCountV"], cmd.opt["DegreeV"]), (3, 2))

    def test_refuses_trimmed_polysurface_analytic_master_and_extrusion_unchanged(self):
        ctx = _HeadlessCtx()
        # 1. Trimmed face
        trimmed = r3.Brep.CreateTrimmedPlane(r3.Plane.WorldXY(), r3.Circle(5.0).ToNurbsCurve())
        self.assertIsNotNone(trimmed)
        self.assertFalse(trimmed.IsSurface)
        ctx.model.add_object(trimmed, "TrimmedFace", 0)

        # 2. Polysurface (6-face solid box Brep)
        box = r3.Brep.CreateFromBox(r3.Box(r3.BoundingBox(r3.Point3d(0, 0, 0), r3.Point3d(2, 2, 2))))
        ctx.model.add_object(box, "SolidBox", 0)

        # 3. Solid with an analytic master / recipe (recorded before adding to File3dm)
        cyl_solid = r3.Brep.CreateFromCylinder(r3.Cylinder(r3.Circle(3.0), 6.0), True, True)
        kernel = bridge._kernel()
        kernel.record_recipe(cyl_solid, {"kind": "cylinder", "radius": 3.0, "height": 6.0})
        ctx.model.add_object(cyl_solid, "MasterCylinder", 0)

        # 4. Extrusion object
        ext = r3.Extrusion.Create(r3.Circle(2.0).ToNurbsCurve(), 5.0, False)
        self.assertIsNotNone(ext)
        ctx.model.add_object(ext, "ExtrusionObj", 0)

        # Warm openNURBS lazy IsSolid cache before capturing exact byte snapshot.
        for o in ctx.model.file.Objects:
            getattr(o.Geometry, "IsSolid", None)
        before = [(o.Attributes.Id, o.Attributes.Name, o.Geometry.Encode())
                  for o in ctx.model.file.Objects]

        for obj_name, expected_phrase in (
            ("TrimmedFace", "trimmed"),
            ("SolidBox", "solid"),
            ("MasterCylinder", "analytic master"),
            ("ExtrusionObj", "extrusion"),
        ):
            cmd = commands.RebuildCmd()
            cmd.args = [[obj_name]]
            cmd.opt.update(PointCountU=6, DegreeU=3, PointCountV=6, DegreeV=3)
            msg, done = ctx.run_recorded(cmd)
            self.assertTrue(done)
            self.assertIn("nothing rebuilt", msg)
            self.assertIn(expected_phrase, msg.lower())
            self.assertEqual(ctx.undo.undo_names(), [])
            after = [(o.Attributes.Id, o.Attributes.Name, o.Geometry.Encode())
                     for o in ctx.model.file.Objects]
            self.assertEqual(after, before)

        # Multi-face open polysurface check via _classify_surface (fake 2-face non-solid Brep)
        fake_poly = SimpleNamespace(Faces=[object(), object()], IsSolid=False, IsSurface=False)
        with patch.object(commands.r3, "Brep", SimpleNamespace), \
             patch.object(kernel, "master_of", return_value=None), \
             patch.object(kernel, "recipe_of", return_value=None):
            ns, reason = commands.RebuildCmd._classify_surface(fake_poly)
            self.assertIsNone(ns)
            self.assertIn("polysurface", reason.lower())

    def test_command_one_undo_redo_and_3dm_roundtrip(self):
        ctx = _HeadlessCtx()
        orig_brep = r3.Brep.CreateFromSurface(_make_cylinder_patch(radius=5.0, height=10.0))
        ctx.model.add_object(orig_brep, "CylPatch", 0)
        orig_encoded = ctx.geom_by_name("CylPatch").Encode()

        cmd = commands.RebuildCmd()
        cmd.args = [["CylPatch"]]
        cmd.opt.update(PointCountU=12, DegreeU=3, PointCountV=4, DegreeV=3, DeleteInput=True)
        msg, done = ctx.run_recorded(cmd)
        self.assertTrue(done)
        self.assertIn("Rebuilt 1 surface(s)", msg)
        self.assertIn("Maximum deviation =", msg)
        self.assertEqual(ctx.undo.undo_names(), ["Rebuild"])
        self.assertIsNone(ctx.geom_by_name("CylPatch"))
        rebuilt_objs = list(ctx.model.file.Objects)
        self.assertEqual(len(rebuilt_objs), 1)
        rebuilt_brep = rebuilt_objs[0].Geometry
        self.assertIsInstance(rebuilt_brep, r3.Brep)
        self.assertTrue(rebuilt_brep.IsSurface)
        rebuilt_srf = rebuilt_brep.Faces[0].ToNurbsSurface()
        self.assertEqual((rebuilt_srf.Points.CountU, rebuilt_srf.Points.CountV), (12, 4))
        self.assertEqual((rebuilt_srf.Degree(0), rebuilt_srf.Degree(1)), (3, 3))

        # .3dm save/reload round-trip
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "rebuilt_surface.3dm")
            self.assertTrue(ctx.model.file.Write(path, 7))
            reloaded = r3.File3dm.Read(path)
            self.assertIsNotNone(reloaded)
            self.assertEqual(len(reloaded.Objects), 1)
            rel_brep = reloaded.Objects[0].Geometry
            self.assertTrue(rel_brep.IsValid and rel_brep.IsSurface)
            rel_srf = rel_brep.Faces[0].ToNurbsSurface()
            self.assertEqual((rel_srf.Points.CountU, rel_srf.Points.CountV), (12, 4))
            self.assertEqual((rel_srf.Degree(0), rel_srf.Degree(1)), (3, 3))
            du, dv = rel_srf.Domain(0), rel_srf.Domain(1)
            p_a = rebuilt_srf.PointAt(0.5 * (du.T0 + du.T1), 0.5 * (dv.T0 + dv.T1))
            p_b = rel_srf.PointAt(0.5 * (du.T0 + du.T1), 0.5 * (dv.T0 + dv.T1))
            self.assertLess(p_a.DistanceTo(p_b), 1e-12)

        # Single Undo restores exact original surface
        self.assertEqual(ctx.undo_last(), "Rebuild")
        self.assertIsNotNone(ctx.geom_by_name("CylPatch"))
        self.assertEqual(ctx.geom_by_name("CylPatch").Encode(), orig_encoded)

        # Redo restores exact rebuilt surface
        self.assertEqual(ctx.redo_last(), "Rebuild")
        self.assertIsNone(ctx.geom_by_name("CylPatch"))
        redo_srf = list(ctx.model.file.Objects)[0].Geometry.Faces[0].ToNurbsSurface()
        self.assertEqual((redo_srf.Points.CountU, redo_srf.Points.CountV), (12, 4))

    def test_native_surface_fit_error_contracts(self):
        plane = _make_bicubic_plane()
        with self.assertRaises(ValueError):
            native_rebuild.fit_surface("not a surface", 4, 3, 4, 3, False, False)
        with self.assertRaises(ValueError):
            native_rebuild.fit_surface(plane, True, 3, 4, 3, False, False)
        with patch.object(native_rebuild, "_surface_binding", None), \
             patch.object(native_rebuild.ctypes, "CDLL", side_effect=OSError("missing")):
            with self.assertRaisesRegex(native_rebuild.NativeRebuildError, "unavailable"):
                native_rebuild.fit_surface(plane, 4, 3, 4, 3, False, False)


if __name__ == "__main__":
    unittest.main()
