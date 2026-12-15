"""Python-to-DLL integration and fail-closed tests for Object Properties (#524)."""
from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import object_properties as op  # noqa: E402
from narwhal3d import rightpanel as rp  # noqa: E402
from narwhal3d.object_properties import (  # noqa: E402
    AggregateValue,
    Capability,
    MIXED,
    ObjectProperties,
    ObjectPropertiesNativeError,
    UNAVAILABLE,
    aggregate,
    aggregate_capabilities,
    aggregate_values,
)


class TestObjectPropertiesNative(unittest.TestCase):
    def test_single_object_and_equal_two_object_selection(self):
        obj_a = ObjectProperties(
            type="curve",
            name="EdgeA",
            layer="Layer 01",
            display_color_source="layer",
            display_color=(1, 2, 3),
            linetype="Continuous",
            linetype_source="layer",
            linetype_scale=1.0,
            print_color_source="display",
            print_color=(1, 2, 3),
            print_width_source="default",
            print_width=0.25,
            no_print=False,
        )
        obj_b = ObjectProperties(
            type="curve",
            name="EdgeA",
            layer="Layer 01",
            display_color_source="layer",
            display_color=(1, 2, 3),
            linetype="Continuous",
            linetype_source="layer",
            linetype_scale=1.0,
            print_color_source="display",
            print_color=(1, 2, 3),
            print_width_source="default",
            print_width=0.25,
            no_print=False,
        )
        rows = aggregate([obj_a, obj_b])
        self.assertEqual(rows["layer"], AggregateValue("same", "Layer 01", True))
        self.assertEqual(rows["display_color"], AggregateValue("same", (1, 2, 3), True))
        self.assertIsInstance(rows["display_color"].value, tuple)
        self.assertEqual(rp._display_value(rows["layer"]), "Layer 01")

        panel = dict(rp.property_rows([obj_a]))
        self.assertEqual(panel["Layer"], "Layer 01")
        self.assertEqual(panel["Display Color"], (1, 2, 3))
        self.assertEqual(panel["Print width"], 0.25)

    def test_two_object_mixed_selection(self):
        obj_a = ObjectProperties(
            type="curve",
            name="A",
            layer="Layer 01",
            display_color_source="layer",
            display_color=(1, 2, 3),
            print_width=0.5,
        )
        obj_b = ObjectProperties(
            type="curve",
            name="B",
            layer="Layer 02",
            display_color_source="layer",
            display_color=(1, 2, 3),
        )
        rows = aggregate([obj_a, obj_b])
        self.assertEqual(rows["type"], AggregateValue("same", "curve", True))
        self.assertEqual(rows["name"], AggregateValue(MIXED, None, True))
        self.assertTrue(rows["name"].mixed)
        self.assertEqual(rows["layer"], AggregateValue(MIXED, None, True))
        # Present value alongside None must be MIXED, never collapsed.
        self.assertEqual(rows["print_width"], AggregateValue(MIXED, None, True))

        panel = dict(rp.property_rows([obj_a, obj_b]))
        self.assertEqual(panel["Selected"], "2 objects")
        self.assertEqual(panel["Type"], "curve")
        self.assertEqual(panel["Name"], "varies")
        self.assertEqual(panel["Layer"], "varies")
        self.assertEqual(panel["Print width"], "varies")

    def test_unrepresentable_fields_are_unavailable_never_mixed(self):
        obj_a = ObjectProperties(
            name="A",
            display_mode={"Perspective": "Wireframe"},
            cast_shadows=True,
            receive_shadows=True,
            isocurve_density=1,
            show_isocurves=True,
            custom_mesh=True,
            custom_mesh_settings={"density": 0.5},
        )
        obj_b = ObjectProperties(
            name="B",
            display_mode={"Perspective": "Shaded"},
            cast_shadows=False,
            receive_shadows=False,
            isocurve_density=3,
            show_isocurves=False,
            custom_mesh=False,
            custom_mesh_settings={"density": 1.0},
        )
        rows = aggregate([obj_a, obj_b])
        self.assertEqual(rows["name"].state, MIXED)

        for field_name in op.RHINO3DM_UNREPRESENTABLE:
            agg = rows[field_name]
            self.assertEqual(
                agg.state,
                UNAVAILABLE,
                f"unrepresentable field {field_name} must be UNAVAILABLE, never MIXED",
            )
            self.assertTrue(agg.unavailable)
            self.assertFalse(agg.mixed)
            self.assertFalse(agg.available)
            self.assertIsNone(agg.value)
            self.assertEqual(rp._display_value(agg), "unavailable")

        caps = aggregate_capabilities([obj_a, obj_b])
        for field_name in op.RHINO3DM_UNREPRESENTABLE:
            self.assertFalse(caps[field_name].available)
            self.assertFalse(caps[field_name].persistent)
            self.assertIn("rhino3dm", caps[field_name].reason)

        with self.assertRaises(KeyError):
            obj_a.capability("does_not_exist")

        panel = dict(rp.property_rows([obj_a, obj_b]))
        self.assertNotIn("Display mode", panel)
        self.assertNotIn("Custom mesh", panel)

    def test_empty_selection_preserved_identically(self):
        rows = aggregate([])
        self.assertEqual(len(rows), 21)
        for agg in rows.values():
            self.assertEqual(agg, AggregateValue(UNAVAILABLE, None, False))

        caps = aggregate_capabilities([])
        self.assertEqual(len(caps), 21)
        for cap in caps.values():
            self.assertEqual(cap, Capability(False, False, "no selected object"))

        self.assertEqual(aggregate_values([]), AggregateValue(UNAVAILABLE, None, False))
        self.assertEqual(aggregate_values([None, None]), AggregateValue(UNAVAILABLE, None, False))
        self.assertEqual(rp.property_rows([]), [("", "No object selected")])

    def test_invalid_source_strings_and_numeric_bounds_refused(self):
        for bad in ("", "display", "default", "specified", "bogus"):
            with self.assertRaises(ValueError):
                ObjectProperties(display_color_source=bad)
        for bad in ("", "material", "default", "specified", "bogus"):
            with self.assertRaises(ValueError):
                ObjectProperties(print_color_source=bad)
        for bad in ("", "display", "material", "specified", "bogus"):
            with self.assertRaises(ValueError):
                ObjectProperties(print_width_source=bad)
        for bad in ("", "custom", "display", "default", "material", "bogus"):
            with self.assertRaises(ValueError):
                ObjectProperties(linetype_source=bad)

        # Case-insensitive valid strings pass.
        ObjectProperties(
            display_color_source="LAYER",
            print_color_source="Display",
            print_width_source="Default",
            linetype_source="Specified",
            isocurve_density=0,
            linetype_scale=0.0,
            print_width=0.0,
        )

        for bad_density in (-1, 4):
            with self.assertRaises(ValueError):
                ObjectProperties(isocurve_density=bad_density)
        with self.assertRaises(ValueError):
            ObjectProperties(linetype_scale=-0.1)
        with self.assertRaises(ValueError):
            ObjectProperties(print_width=-0.1)

    def test_value_equality_edge_cases_and_module_dir(self):
        # NaN != NaN -> MIXED.
        self.assertEqual(
            aggregate_values([float("nan"), float("nan")]).state,
            MIXED,
        )
        # Integer precision above 2^53 is preserved (no f64 rounding).
        self.assertEqual(aggregate_values([2**53, 2**53 + 1]).state, MIXED)
        self.assertEqual(aggregate_values([2**53 + 1, 2**53 + 1]).state, "same")
        # Tuple vs tagged-key dict never collide.
        self.assertEqual(
            aggregate_values([(1, 2), {"__tuple__": [1, 2]}]).state,
            MIXED,
        )
        # Plain dicts still compare equal by content regardless of key order.
        self.assertEqual(
            aggregate_values([{"a": 1, "b": 2}, {"b": 2, "a": 1}]).state,
            "same",
        )
        # CAD-strict bool != int.
        self.assertEqual(aggregate_values([True, 1]).state, MIXED)
        # Module __dir__() exposes lazy schema exports.
        names = dir(op)
        for export_name in (
            "DISPLAY_COLOR_SOURCES",
            "PRINT_COLOR_SOURCES",
            "PRINT_WIDTH_SOURCES",
            "LINETYPE_SOURCES",
            "RHINO3DM_UNREPRESENTABLE",
        ):
            self.assertIn(export_name, names)

    def test_missing_library_fails_closed_with_named_error(self):
        env = dict(os.environ)
        env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core.dll")
        code = (
            "from narwhal3d.object_properties import ObjectProperties, ObjectPropertiesNativeError\n"
            "try:\n"
            "    ObjectProperties(layer='Default')\n"
            "except ObjectPropertiesNativeError as exc:\n"
            "    print('NAMED_ERROR:', type(exc).__name__)\n"
            "else:\n"
            "    raise SystemExit('expected ObjectPropertiesNativeError')\n"
        )
        proc = subprocess.run(
            [sys.executable, "-B", "-c", code],
            cwd=str(ROOT),
            env=env,
            text=True,
            capture_output=True,
            check=True,
        )
        self.assertIn("NAMED_ERROR: ObjectPropertiesNativeError", proc.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
