#!/usr/bin/env python3
"""Focused tests for DXF export handling of empty PolyCurves (Issue #545).

Runs directly with `python -B spike/test_dxf_empty_polycurve.py` (with `rhino3dm`
when installed, or a minimal `rhino3dm` stub when unavailable on Windows) while
exercising the real Rust `narwhal_pure_core` DXF export planner, writer, and
reader through `export_commands`.
"""
import importlib.util
import os
from pathlib import Path
import shutil
import sys
import tempfile
import types
import unittest
import uuid

ROOT = Path(__file__).resolve().parents[1]


def _make_rhino3dm_stub():
    r3 = types.ModuleType("rhino3dm")

    class Point3d:
        def __init__(self, x=0.0, y=0.0, z=0.0):
            self.X = float(x)
            self.Y = float(y)
            self.Z = float(z)

    class Curve:
        IsClosed = False

        def IsLinear(self):
            return False

        def TryGetPolyline(self):
            return None

        def IsCircle(self):
            return False

        def IsArc(self):
            return False

    class PolyCurve(Curve):
        def __init__(self, exploded=None):
            self._exploded = exploded

        def Explode(self):
            return self._exploded

    class LineCurve(Curve):
        def __init__(self, p0, p1):
            self.PointAtStart = p0
            self.PointAtEnd = p1

        def IsLinear(self):
            return True

    class ArcCurve(Curve):
        pass

    class PolylineCurve(Curve):
        pass

    class ObjectAttributes:
        def __init__(self):
            self.Name = ""
            self.Id = uuid.uuid4()
            self.LayerIndex = 0

    class Layer:
        def __init__(self):
            self.Name = "Default"
            self.Color = (0, 0, 0, 255)

    class Settings:
        ModelUnitSystem = "Millimeters"

    class File3dm:
        def __init__(self):
            self.Settings = Settings()
            self.Layers = [Layer()]
            self.Objects = []

    r3.Point3d = Point3d
    r3.Curve = Curve
    r3.PolyCurve = PolyCurve
    r3.LineCurve = LineCurve
    r3.ArcCurve = ArcCurve
    r3.PolylineCurve = PolylineCurve
    r3.ObjectAttributes = ObjectAttributes
    r3.Layer = Layer
    r3.File3dm = File3dm
    return r3


def _load_export_modules():
    saved = {k: sys.modules.get(k) for k in (
        "rhino3dm",
        "narwhal3d",
        "narwhal3d.commands",
        "narwhal3d.filedialog",
        "narwhal3d.print2d",
        "narwhal3d.units",
        "narwhal3d.native_dxf",
        "narwhal3d.dxf_writer",
        "narwhal3d.dxf_reader",
        "narwhal3d.native_dxf_export_plan",
        "narwhal3d.native_nearest",
        "narwhal3d.export_commands",
    )}

    try:
        try:
            import rhino3dm as r3  # type: ignore
            has_real_r3 = True
        except ImportError:
            r3 = _make_rhino3dm_stub()
            sys.modules["rhino3dm"] = r3
            has_real_r3 = False

        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        pkg.__package__ = "narwhal3d"
        sys.modules["narwhal3d"] = pkg

        commands_stub = types.ModuleType("narwhal3d.commands")
        commands_stub.TEXT = "TEXT"
        commands_stub.OBJECTS_MULTI = "OBJECTS_MULTI"
        commands_stub.COMMANDS = {}
        commands_stub.Command = type("Command", (), {})
        commands_stub.opts = types.SimpleNamespace(
            Option=lambda *a, **kw: None,
            VALUE="VALUE",
            TOGGLE="TOGGLE",
            ENUM="ENUM",
        )
        sys.modules["narwhal3d.commands"] = commands_stub
        pkg.commands = commands_stub

        filedialog_stub = types.ModuleType("narwhal3d.filedialog")
        sys.modules["narwhal3d.filedialog"] = filedialog_stub
        pkg.filedialog = filedialog_stub

        print2d_stub = types.ModuleType("narwhal3d.print2d")
        print2d_stub.model_unit_mm = lambda model: (
            1.0,
            model.unit_system() if callable(getattr(model, "unit_system", None)) else "Millimeters",
        )
        print2d_stub._rgb = lambda model, obj, mode: (0.0, 0.0, 0.0)
        sys.modules["narwhal3d.print2d"] = print2d_stub
        pkg.print2d = print2d_stub

        units_stub = types.ModuleType("narwhal3d.units")
        units_stub.document_tolerance = lambda model: 1e-3
        sys.modules["narwhal3d.units"] = units_stub
        pkg.units = units_stub

        def load_mod(name):
            full = f"narwhal3d.{name}"
            spec = importlib.util.spec_from_file_location(full, ROOT / "narwhal3d" / f"{name}.py")
            mod = importlib.util.module_from_spec(spec)
            sys.modules[full] = mod
            setattr(pkg, name, mod)
            spec.loader.exec_module(mod)
            return mod

        for mod_name in (
            "native_dxf",
            "dxf_writer",
            "dxf_reader",
            "native_dxf_export_plan",
            "native_nearest",
            "export_commands",
        ):
            load_mod(mod_name)
    except Exception:
        _restore_modules(saved)
        raise

    return {
        "r3": r3,
        "has_real_r3": has_real_r3,
        "export_commands": sys.modules["narwhal3d.export_commands"],
        "native_nearest": sys.modules["narwhal3d.native_nearest"],
        "dxf_reader": sys.modules["narwhal3d.dxf_reader"],
        "saved": saved,
    }


def _restore_modules(saved):
    for key, prev in saved.items():
        if prev is None:
            sys.modules.pop(key, None)
        else:
            sys.modules[key] = prev


class DxfEmptyPolyCurveTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.env = _load_export_modules()
        cls.r3 = cls.env["r3"]
        cls.has_real_r3 = cls.env["has_real_r3"]
        cls.export_commands = cls.env["export_commands"]
        cls.native_nearest = cls.env["native_nearest"]
        cls.dxf_reader = cls.env["dxf_reader"]

    @classmethod
    def tearDownClass(cls):
        _restore_modules(cls.env["saved"])

    def setUp(self):
        self.tmpdir = tempfile.mkdtemp(prefix="narwhal_dxf_empty_pc_")

    def tearDown(self):
        shutil.rmtree(self.tmpdir, ignore_errors=True)

    def _make_obj(self, geom, name):
        attrs = self.r3.ObjectAttributes()
        attrs.Name = name
        attrs.Id = uuid.uuid4()
        attrs.LayerIndex = 0
        return types.SimpleNamespace(Geometry=geom, Attributes=attrs)

    def _make_model(self):
        doc = self.r3.File3dm()
        return types.SimpleNamespace(file=doc, unit_system=lambda: "Millimeters")

    def _make_polycurve_with_explode(self, exploded):
        if not self.has_real_r3:
            return self.r3.PolyCurve(exploded)

        class CustomPolyCurve(self.r3.PolyCurve):
            def Explode(self_inner):
                return exploded

        return CustomPolyCurve()

    def test_empty_polycurve_explode_none_skipped_and_named(self):
        empty_pc = self.r3.PolyCurve()
        self.assertIsNone(empty_pc.Explode())
        line = self.r3.LineCurve(self.r3.Point3d(0, 0, 0), self.r3.Point3d(10, 0, 0))
        objs = [
            self._make_obj(empty_pc, "empty_poly"),
            self._make_obj(line, "good_line"),
        ]
        out_path = os.path.join(self.tmpdir, "mixed_none.dxf")

        ok, msg = self.export_commands.export_objects(
            self._make_model(), objs, out_path, tolerance=1e-3
        )

        self.assertTrue(ok, msg)
        self.assertTrue(os.path.isfile(out_path))
        parsed = self.dxf_reader.read_dxf(out_path)
        self.assertEqual(len(parsed["entities"]), 1)
        self.assertEqual(parsed["entities"][0]["type"], "LINE")
        self.assertEqual(parsed["entities"][0]["p0"], (0.0, 0.0, 0.0))
        self.assertEqual(parsed["entities"][0]["p1"], (10.0, 0.0, 0.0))
        self.assertIn("Exported 1 DXF entity", msg)
        self.assertIn("empty_poly", msg)
        self.assertIn("empty PolyCurve", msg)

    def test_empty_polycurve_explode_empty_list_skipped_and_named(self):
        empty_list_pc = self._make_polycurve_with_explode([])
        line = self.r3.LineCurve(self.r3.Point3d(1, 2, 0), self.r3.Point3d(5, 2, 0))
        objs = [
            self._make_obj(empty_list_pc, "empty_list_poly"),
            self._make_obj(line, "good_line"),
        ]
        out_path = os.path.join(self.tmpdir, "mixed_list.dxf")

        ok, msg = self.export_commands.export_objects(
            self._make_model(), objs, out_path, tolerance=1e-3
        )

        self.assertTrue(ok, msg)
        self.assertTrue(os.path.isfile(out_path))
        parsed = self.dxf_reader.read_dxf(out_path)
        self.assertEqual([e["type"] for e in parsed["entities"]], ["LINE"])
        self.assertIn("empty_list_poly", msg)
        self.assertIn("empty PolyCurve", msg)

    def test_nested_empty_polycurve_skipped_and_named(self):
        inner_empty = self.r3.PolyCurve()
        outer_pc = self._make_polycurve_with_explode([inner_empty])
        line = self.r3.LineCurve(self.r3.Point3d(0, 0, 0), self.r3.Point3d(3, 4, 0))
        objs = [
            self._make_obj(outer_pc, "nested_empty_poly"),
            self._make_obj(line, "good_line"),
        ]
        out_path = os.path.join(self.tmpdir, "mixed_nested.dxf")

        ok, msg = self.export_commands.export_objects(
            self._make_model(), objs, out_path, tolerance=1e-3
        )

        self.assertTrue(ok, msg)
        self.assertTrue(os.path.isfile(out_path))
        parsed = self.dxf_reader.read_dxf(out_path)
        self.assertEqual([e["type"] for e in parsed["entities"]], ["LINE"])
        self.assertIn("nested_empty_poly", msg)
        self.assertIn("empty PolyCurve", msg)

    def test_all_empty_polycurves_refused_and_no_file_written(self):
        empty_none = self.r3.PolyCurve()
        empty_list = self._make_polycurve_with_explode([])
        objs = [
            self._make_obj(empty_none, "only_empty_none"),
            self._make_obj(empty_list, "only_empty_list"),
        ]
        out_path = os.path.join(self.tmpdir, "all_empty.dxf")

        ok, msg = self.export_commands.export_objects(
            self._make_model(), objs, out_path, tolerance=1e-3
        )

        self.assertFalse(ok)
        self.assertFalse(os.path.exists(out_path))
        self.assertIn("nothing to export", msg)
        self.assertIn("only_empty_none", msg)
        self.assertIn("only_empty_list", msg)
        self.assertIn("empty PolyCurve", msg)

    def test_dxf_entities_direct_raises_refused_not_typeerror(self):
        for empty_pc in (self.r3.PolyCurve(), self._make_polycurve_with_explode([])):
            with self.assertRaises(self.native_nearest.DxfApproxRefused):
                self.export_commands._dxf_entities(empty_pc, 1e-3, 1.0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
