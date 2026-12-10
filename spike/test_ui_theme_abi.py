"""Focused Theme ABI 1 adapter tests against the compiled `narwhal_ui_core` library (#386).

Exercises `narwhal3d/native_ui_theme.py`, `uiscale.py`, `design.py`, and the
`apply_menu_theme` write plan against independently derived IEC 61966-2-1 / DPI
expectations, the frozen pre-retirement parity fixture, and fail-closed missing
library checks (no Python fallback).
"""
from __future__ import annotations

import ast
import importlib
import json
import os
from pathlib import Path
import subprocess
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
GOLDEN_PATH = ROOT / "native/ui_core/tests/data/theme_parity_golden.json"


def _load_package():
    pkg_name = "_ui_theme_abi_test"
    pkg = types.ModuleType(pkg_name)
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules[pkg_name] = pkg
    native = importlib.import_module(pkg_name + ".native_ui_theme")
    uiscale = importlib.import_module(pkg_name + ".uiscale")
    os.environ.setdefault("NARWHAL3D_THEME", "light")
    design = importlib.import_module(pkg_name + ".design")
    return native, uiscale, design


class UiThemeAbiTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.native, cls.uiscale, cls.design = _load_package()
        cls.golden = json.loads(GOLDEN_PATH.read_text(encoding="utf-8"))

    def test_srgb_iec_61966_2_1_round_trip_and_parity(self):
        for byte, expected in enumerate(self.golden["srgb_to_linear"]):
            lin = self.design.srgb_to_linear(byte)
            self.assertAlmostEqual(lin, expected, delta=1e-15)
            # Independent IEC 61966-2-1 inverse
            srgb_back = lin * 12.92 if lin <= 0.0031308 else 1.055 * (lin ** (1.0 / 2.4)) - 0.055
            self.assertAlmostEqual(srgb_back, byte / 255.0, delta=1e-12)

    def test_dpi_72_96_144_192_and_auto_scale(self):
        for case in self.golden["auto_scale_cases"]:
            self.assertEqual(self.uiscale.auto_scale(case["w"], case["h"]), case["scale"])
        for case in self.golden["blender_view_scale_cases"]:
            self.assertEqual(
                self.uiscale.blender_view_scale(
                    case["target"], case["effective_now"], case["view_now"]
                ),
                case["result"],
            )
        # Independent closed-form checks for DPI 72, 96, 144, 192
        self.assertEqual(self.uiscale.blender_view_scale(1.5, 1.0 * 72 / 72, 1.0), 1.5)
        self.assertEqual(self.uiscale.blender_view_scale(1.5, 1.0 * 96 / 72, 1.0), 1.125)
        self.assertEqual(self.uiscale.blender_view_scale(1.5, 1.0 * 144 / 72, 1.0), 0.75)
        self.assertEqual(self.uiscale.blender_view_scale(1.5, 1.0 * 192 / 72, 1.0), 0.5625)

    def test_valid_percent_chosen_scale_and_apply(self):
        for case in self.golden["valid_percent_cases"]:
            self.assertEqual(self.uiscale.valid_percent(case["percent"]), case["valid"])
        self.assertFalse(self.uiscale.valid_percent(100.0))
        self.assertFalse(self.uiscale.valid_percent(True))
        for case in self.golden["chosen_scale_cases"]:
            self.assertEqual(
                self.uiscale.chosen_scale(case["percent"], case["w"], case["h"]),
                case["scale"],
            )
        mod = types.ModuleType("_test_uiscale_mod")
        mod.INT_H = 10
        mod.FLOAT_W = 2.5
        self.uiscale.register(mod, ("INT_H", "FLOAT_W"))
        self.uiscale.apply(1.5)
        self.assertEqual(mod.INT_H, 15)
        self.assertEqual(mod.FLOAT_W, 3.75)
        self.assertEqual(self.uiscale.px(20), 30.0)
        self.uiscale.apply(1.0)

    def test_theme_field_map_and_apply_menu_theme_parity(self):
        # Extract _theme_set and apply_menu_theme from ui.py and run against a mock bpy theme
        src = (ROOT / "narwhal3d/ui.py").read_text(encoding="utf-8")
        tree = ast.parse(src)
        fns = [
            n
            for n in tree.body
            if isinstance(n, ast.FunctionDef) and n.name in {"_theme_set", "apply_menu_theme"}
        ]
        self.assertEqual({n.name for n in fns}, {"_theme_set", "apply_menu_theme"})

        initial = self.design.THEME
        try:
            for name in ("light", "dark"):
                self.design.set_theme(name)
                expected_theme = self.golden["themes"][name]
                self.assertEqual(self.design.grid_blend(), expected_theme["grid_blend"])
                bt = self.design.blender_theme()
                for wk, wv in expected_theme["blender_theme"].items():
                    self.assertIn(wk, bt)
                    for pk, pv in wv.items():
                        exp = tuple(pv) if isinstance(pv, list) else pv
                        self.assertEqual(bt[wk][pk], exp)

                # Build fake bpy theme object and verify every field written by apply_menu_theme
                def make_widget():
                    return types.SimpleNamespace(
                        inner=(0.0, 0.0, 0.0, 0.0),
                        inner_sel=(0.0, 0.0, 0.0, 0.0),
                        outline=(0.0, 0.0, 0.0, 0.0),
                        outline_sel=(0.0, 0.0, 0.0, 0.0),
                        item=(0.0, 0.0, 0.0, 0.0),
                        text=(0.0, 0.0, 0.0, 0.0),
                        text_sel=(0.0, 0.0, 0.0, 0.0),
                        roundness=0.0,
                        show_shaded=True,
                    )

                widgets = types.SimpleNamespace(
                    menu_shadow_fac=0.0,
                    menu_shadow_width=0,
                    editor_border=(0.0, 0.0, 0.0),
                    editor_outline=(0.0, 0.0, 0.0),
                    **{wk: make_widget() for wk in expected_theme["blender_theme"]},
                )

                def make_space():
                    return types.SimpleNamespace(
                        space=types.SimpleNamespace(
                            header=(0.0, 0.0, 0.0, 0.0),
                            back=(0.0, 0.0, 0.0, 0.0),
                            text=(0.0, 0.0, 0.0),
                            header_text=(0.0, 0.0, 0.0),
                            title=(0.0, 0.0, 0.0),
                            text_hi=(0.0, 0.0, 0.0),
                            header_text_hi=(0.0, 0.0, 0.0),
                        )
                    )

                theme_obj = types.SimpleNamespace(
                    user_interface=widgets,
                    topbar=make_space(),
                    info=make_space(),
                    statusbar=make_space(),
                    view_3d=make_space(),
                )
                fake_bpy = types.SimpleNamespace(
                    context=types.SimpleNamespace(
                        preferences=types.SimpleNamespace(themes=[theme_obj])
                    )
                )
                ns = {"bpy": fake_bpy, "design": self.design}
                exec(compile(ast.Module(body=fns, type_ignores=[]), "narwhal3d/ui.py", "exec"), ns)
                written = ns["apply_menu_theme"]()
                self.assertGreater(written, 150)
                self.assertEqual(widgets.menu_shadow_fac, 0.25)
                self.assertEqual(widgets.menu_shadow_width, 4)
                self.assertEqual(
                    widgets.editor_border,
                    self.design.rgb01(self.design.APP_BG)[:3],
                )
                for wk, wv in expected_theme["blender_theme"].items():
                    w_obj = getattr(widgets, wk)
                    for pk, pv in wv.items():
                        exp = tuple(pv) if isinstance(pv, list) else pv
                        self.assertEqual(getattr(w_obj, pk), exp, (name, wk, pk))
                for ed, (bg, txt, strong) in expected_theme["space_colours"].items():
                    sp = getattr(theme_obj, ed).space
                    self.assertEqual(sp.header, self.design.rgb01(bg))
                    self.assertEqual(sp.text, self.design.rgb01(txt)[:3])
                    self.assertEqual(sp.text_hi, self.design.rgb01(strong)[:3])
        finally:
            self.design.set_theme(initial)

    def test_missing_library_fails_closed_without_python_fallback(self):
        env = dict(os.environ)
        env["NARWHAL_UI_CORE_LIBRARY"] = str(ROOT / "nonexistent_narwhal_ui_core_lib.missing")
        proc = subprocess.run(
            [
                sys.executable,
                "-B",
                "-c",
                (
                    "import importlib.util; "
                    f"spec = importlib.util.spec_from_file_location('t', {str(ROOT / 'narwhal3d/native_ui_theme.py')!r}); "
                    "m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m); "
                    "m.srgb_to_linear(128)"
                ),
            ],
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("required native UI theme ABI 1 is unavailable", proc.stderr)


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(UiThemeAbiTests)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    if not result.wasSuccessful():
        sys.exit(1)
