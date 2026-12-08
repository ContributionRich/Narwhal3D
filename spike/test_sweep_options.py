"""Tests for Sweep1 and Sweep2 options (Issue #55).

Covers:
  * Required Rust-backed validation, Sweep2 station scaling, and rail-refit search
    planning (`narwhal3d.native_sweep_options` -> `narwhal_pure_core`).
  * `MaintainHeight` (Sweep2 width-only scaling, preserving cross-section height).
  * `RefitRail` / `RefitRails` (Rust-planned cubic NURBS refit search loop).
  * Explicit by-name refusals for unimplemented options (`ClosedSweep`, `Point`,
    `ShapeBlending`, `ChainEdges`, `UntrimmedMiters`) with zero document changes.
  * Command-level `Sweep1Cmd` and `Sweep2Cmd` option parsing and refusal contracts.
"""
from __future__ import annotations

import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_sweep_options as nso

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _line(a, b):
    return r3.LineCurve(r3.Point3d(*a), r3.Point3d(*b))


class NativeSweepOptionsRustTests(unittest.TestCase):
    """Direct verification of the Rust C ABI in `narwhal_pure_core`."""

    def test_validate_defaults_and_supported_options(self):
        before = nso._native_calls
        p1 = nso.validate_sweep_options(rail_count=1, section_count=1)
        self.assertEqual(p1.rail_count, 1)
        self.assertFalse(p1.maintain_height)
        self.assertFalse(p1.refit_enabled)
        self.assertEqual(p1.refit_tolerance, 0.0)

        p2 = nso.validate_sweep_options(
            rail_count=2,
            section_count=1,
            maintain_height=True,
            refit_tolerance=0.05,
        )
        self.assertEqual(p2.rail_count, 2)
        self.assertTrue(p2.maintain_height)
        self.assertTrue(p2.refit_enabled)
        self.assertAlmostEqual(p2.refit_tolerance, 0.05, places=12)
        self.assertGreaterEqual(nso._native_calls, before + 2)

    def test_unimplemented_options_refused_by_name(self):
        with self.assertRaisesRegex(ValueError, "ClosedSweep.*not implemented"):
            nso.validate_sweep_options(rail_count=1, closed_sweep=True)
        with self.assertRaisesRegex(ValueError, "ClosedSweep.*not implemented"):
            nso.validate_sweep_options(rail_count=2, closed_sweep=True)
        with self.assertRaisesRegex(ValueError, "Point.*not implemented"):
            nso.validate_sweep_options(rail_count=1, has_start_point=True)
        with self.assertRaisesRegex(ValueError, "Point.*not implemented"):
            nso.validate_sweep_options(rail_count=2, has_end_point=True)

    def test_domain_refusals(self):
        with self.assertRaisesRegex(ValueError, "MaintainHeight"):
            nso.validate_sweep_options(rail_count=1, maintain_height=True)
        with self.assertRaisesRegex(ValueError, "all-point"):
            nso.validate_sweep_options(rail_count=1, section_count=0)
        with self.assertRaisesRegex(ValueError, "rail_count"):
            nso.validate_sweep_options(rail_count=3)
        for bad_tol in (-0.01, math.nan, math.inf, -math.inf, 2.0e6, "abc"):
            with self.assertRaisesRegex(ValueError, "RefitRail"):
                nso.validate_sweep_options(rail_count=1, refit_tolerance=bad_tol)

    def test_station_scales_closed_form_uniform_vs_maintain_height(self):
        # Asymmetric spans: base=4.0, stations=[4.0, 5.0, 10.0, 6.0].
        # Independent closed-form width ratios: [1.0, 1.25, 2.5, 1.5].
        spans = [4.0, 5.0, 10.0, 6.0]
        expected_w = [1.0, 1.25, 2.5, 1.5]

        uniform = nso.compute_station_scales(
            len(spans), base_span=4.0, station_spans=spans, maintain_height=False
        )
        for (sx, sy, sz), w in zip(uniform, expected_w):
            self.assertAlmostEqual(sx, w, places=12)
            self.assertAlmostEqual(sy, w, places=12)
            self.assertAlmostEqual(sz, w, places=12)

        keep_h = nso.compute_station_scales(
            len(spans), base_span=4.0, station_spans=spans, maintain_height=True
        )
        for (sx, sy, sz), w in zip(keep_h, expected_w):
            self.assertAlmostEqual(sx, w, places=12)
            self.assertAlmostEqual(sy, 1.0, places=12)
            self.assertAlmostEqual(sz, 1.0, places=12)

        with self.assertRaises(ValueError):
            nso.compute_station_scales(2, base_span=0.0, station_spans=[1.0, 2.0])
        with self.assertRaises(ValueError):
            nso.compute_station_scales(2, base_span=1.0, station_spans=[1.0, 0.0])

    def test_refit_budget_and_step_search_in_rust(self):
        loose = nso.refit_initial_point_count(10.0, 1.0)
        tight = nso.refit_initial_point_count(10.0, 1e-4)
        self.assertGreaterEqual(loose, 8)
        self.assertLessEqual(loose, 128)
        self.assertGreaterEqual(tight, loose)
        self.assertLessEqual(tight, 128)

        self.assertEqual(nso.refit_step(16, 0.004, 0.01), 0)
        self.assertEqual(nso.refit_step(16, 0.01, 0.01), 0)
        self.assertEqual(nso.refit_step(16, 0.05, 0.01), 32)
        self.assertEqual(nso.refit_step(96, 0.05, 0.01), 128)
        self.assertEqual(nso.refit_step(16, math.inf, 0.01), 32)
        with self.assertRaisesRegex(ValueError, "RefitRail"):
            nso.refit_step(128, 0.05, 0.01)
        with self.assertRaisesRegex(ValueError, "RefitRail"):
            nso.refit_step(128, math.nan, 0.01)

    def test_missing_or_empty_library_refuses_explicitly(self):
        saved = os.environ.get("NARWHAL_PURE_CORE")
        try:
            os.environ["NARWHAL_PURE_CORE"] = ""
            nso._reset_for_tests()
            with self.assertRaises(nso.NativeSweepOptionsError):
                nso.validate_sweep_options(rail_count=1)

            os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_pure_core.dll")
            nso._reset_for_tests()
            with self.assertRaises(nso.NativeSweepOptionsError):
                nso.validate_sweep_options(rail_count=1)
        finally:
            if saved is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = saved
            nso._reset_for_tests()


class SweepCommandOptionsTests(unittest.TestCase):
    """Command-level tests for Sweep1Cmd and Sweep2Cmd options (isolated from rhino3dm)."""

    def _load_solid_commands_isolated(self):
        saved_modules = dict(sys.modules)
        pkg = sys.modules.get("narwhal3d")
        saved_pkg_attrs = dict(vars(pkg)) if pkg is not None else None

        def restore():
            for key in list(sys.modules):
                if key not in saved_modules:
                    del sys.modules[key]
            for key, mod in saved_modules.items():
                sys.modules[key] = mod
            if pkg is not None and saved_pkg_attrs is not None:
                for attr in list(vars(pkg)):
                    if attr not in saved_pkg_attrs:
                        delattr(pkg, attr)
                for attr, val in saved_pkg_attrs.items():
                    setattr(pkg, attr, val)

        try:
            stub_r3 = types.ModuleType("rhino3dm")
            stub_r3.Brep = type("Brep", (), {"Faces": [1]})
            sys.modules["rhino3dm"] = stub_r3

            def _load_real(subname, rel):
                full = f"narwhal3d.{subname}"
                spec = importlib.util.spec_from_file_location(full, ROOT / rel)
                mod = importlib.util.module_from_spec(spec)
                sys.modules[full] = mod
                setattr(pkg, subname, mod)
                spec.loader.exec_module(mod)
                return mod

            opts_mod = _load_real("options", "narwhal3d/options.py")

            stub_cmds = types.ModuleType("narwhal3d.commands")
            stub_cmds.POINT = "point"
            stub_cmds.OBJECTS = "objects"
            stub_cmds.OBJECTS_MULTI = "objects_multi"
            stub_cmds.NUMBER = "number"
            stub_cmds.DISTANCE = "distance"
            stub_cmds.COMMANDS = {}
            stub_cmds._num = lambda v: f"{v:g}"
            stub_cmds.HeightAxisMixin = type("HeightAxisMixin", (), {})
            stub_cmds.parse_number = float
            stub_cmds.parse_point = lambda *_a, **_kw: (0.0, 0.0, 0.0)

            class _BaseCmd:
                name = ""
                steps = []
                options = ()

                def __init__(self):
                    self.args = []
                    self.step_index = 0
                    self._pending_multi = []
                    self.pending_option = None
                    self.opt = {o.name: o.default for o in self.options if o.kind != opts_mod.MODE}

                def begin(self, _ctx):
                    return ""

                def on_mode(self, name, _ctx):
                    return f"{self.name}: the {name} option is not implemented yet", False

                def on_option_set(self, _option, _value, _ctx):
                    return None

                def feed(self, text, ctx):
                    raw = (text or "").strip()
                    by_name = {o.name.lower(): o for o in self.options}
                    if "=" in raw:
                        k, v = raw.split("=", 1)
                        opt = by_name.get(k.strip().lower())
                        if opt is None:
                            return f"{self.name}: unknown option {k}", False
                        if opt.kind == opts_mod.TOGGLE:
                            val = v.strip().lower() in ("yes", "y", "true", "1", "on")
                        elif opt.kind == opts_mod.VALUE:
                            val = float(v.strip())
                        else:
                            val = v.strip()
                        self.opt[opt.name] = val
                        out = self.on_option_set(opt, val, ctx)
                        if out is not None:
                            return out
                        return f"{self.name}: {opt.name}={self.opt[opt.name]}", False
                    opt = by_name.get(raw.lower())
                    if opt is not None and opt.kind == opts_mod.MODE:
                        return self.on_mode(opt.name, ctx)
                    return f"{self.name}: {raw}", False

            stub_cmds.Command = _BaseCmd
            stub_cmds.register = lambda cls: cls
            sys.modules["narwhal3d.commands"] = stub_cmds
            setattr(pkg, "commands", stub_cmds)

            for stub_name in ("bridge", "kernel", "curve_inputs", "cplane", "solid_previews", "state"):
                m = types.ModuleType(f"narwhal3d.{stub_name}")
                if stub_name == "curve_inputs":
                    m.CurveInputError = type("CurveInputError", (Exception,), {})
                    m.PickSequence = type("PickSequence", (), {"__init__": lambda self: None})
                    m.WholeCurvePick = type("WholeCurvePick", (), {})
                    m.resolve = lambda ctx, ref: ctx.curves[ref]
                elif stub_name == "kernel":
                    m.honesty_problem = lambda _out: None
                    m.representation_of = lambda _out: "exact"
                    m.MESH_DERIVED = "mesh"
                elif stub_name == "state":
                    m.app_state = types.SimpleNamespace(doc_path=None, active_command=None)
                sys.modules[f"narwhal3d.{stub_name}"] = m
                setattr(pkg, stub_name, m)

            sc = _load_real("solid_commands", "narwhal3d/solid_commands.py")
            return sc, restore
        except Exception:
            restore()
            raise

    def _make_stub_ctx(self):
        return types.SimpleNamespace(
            added=[],
            cplane=None,
            selected_objects=lambda: [],
            select_by_names=lambda _names: None,
            selected_subobjects=lambda: [],
            clear_subobject_selection=lambda: None,
        )

    def test_sweep1_command_options_and_refusals(self):
        sc, restore = self._load_solid_commands_isolated()
        try:
            ctx = self._make_stub_ctx()
            cmd = sc.Sweep1Cmd()
            cmd.begin(ctx)

            msg, done = cmd.feed("RefitRail=0.05", ctx)
            self.assertFalse(done)
            self.assertAlmostEqual(cmd.opt["RefitRail"], 0.05, places=12)

            msg, done = cmd.feed("RefitRail=-0.2", ctx)
            self.assertFalse(done)
            self.assertIn("RefitRail", msg)
            self.assertEqual(cmd.opt["RefitRail"], 0.0)

            for opt_name in ("ClosedSweep", "Point", "ShapeBlending", "ChainEdges", "UntrimmedMiters"):
                msg, done = cmd.feed(opt_name, ctx)
                self.assertFalse(done)
                self.assertIn("not implemented", msg.lower())
                self.assertEqual(ctx.added, [])
        finally:
            restore()

    def test_sweep2_command_options_and_refusals(self):
        sc, restore = self._load_solid_commands_isolated()
        try:
            ctx = self._make_stub_ctx()
            cmd = sc.Sweep2Cmd()
            cmd.begin(ctx)

            self.assertFalse(cmd.opt["MaintainHeight"])
            msg, done = cmd.feed("MaintainHeight=Yes", ctx)
            self.assertFalse(done)
            self.assertTrue(cmd.opt["MaintainHeight"])

            msg, done = cmd.feed("RefitRails=0.02", ctx)
            self.assertFalse(done)
            self.assertAlmostEqual(cmd.opt["RefitRails"], 0.02, places=12)

            msg, done = cmd.feed("RefitRails=-1", ctx)
            self.assertFalse(done)
            self.assertIn("RefitRail", msg)
            self.assertEqual(cmd.opt["RefitRails"], 0.0)

            for opt_name in ("ClosedSweep", "Point", "ChainEdges"):
                msg, done = cmd.feed(opt_name, ctx)
                self.assertFalse(done)
                self.assertIn("not implemented", msg.lower())
                self.assertEqual(ctx.added, [])
        finally:
            restore()

    def test_empty_section_names_refuses_cleanly_without_attribute_error(self):
        sc, restore = self._load_solid_commands_isolated()
        try:
            ctx = types.SimpleNamespace(curves={"Rail": object(), "RailB": object()})
            cmd1 = sc.Sweep1Cmd()
            cmd1.args = ["Rail", ["Rail"]]  # rail selected again -> filtered out
            self.assertEqual(cmd1._curves(ctx), "no cross-section curve was selected")

            cmd2 = sc.Sweep2Cmd()
            cmd2.args = ["Rail", "RailB", []]
            self.assertEqual(cmd2._curves(ctx), "no cross-section curve was selected")
        finally:
            restore()


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm not installed")
class SweepGeometryOptionsTests(unittest.TestCase):
    """Exact geometry tests with rhino3dm (skipped only when rhino3dm is absent)."""

    def test_sweep2_maintain_height_vs_uniform_scale(self):
        from narwhal3d import sweep

        # Diverging straight rails: span grows from 4.0 to 12.0 (3x width).
        ra = _line((0, 0, 0), (10, 0, 0))
        rb = _line((0, 4, 0), (10, 12, 0))
        arch = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(0, 0, 0), r3.Point3d(0, 2, 3), r3.Point3d(0, 4, 0)], 2
        )
        mh_secs = sweep.sweep2_sections(ra, rb, arch, stations=5, maintain_height=True)
        un_secs = sweep.sweep2_sections(ra, rb, arch, stations=5, maintain_height=False)

        start_h = mh_secs[0].GetBoundingBox().Max.Z - mh_secs[0].GetBoundingBox().Min.Z
        mh_end_bb = mh_secs[-1].GetBoundingBox()
        un_end_bb = un_secs[-1].GetBoundingBox()

        self.assertAlmostEqual(mh_end_bb.Max.Y - mh_end_bb.Min.Y, 12.0, places=6)
        self.assertAlmostEqual(mh_end_bb.Max.Z - mh_end_bb.Min.Z, start_h, places=6)
        self.assertAlmostEqual(un_end_bb.Max.Z - un_end_bb.Min.Z, start_h * 3.0, places=6)

        brep = sweep.sweep2(ra, rb, arch, maintain_height=True)
        self.assertIsNotNone(brep)
        self.assertTrue(brep.IsValid)
        self.assertEqual(len(brep.Faces), 1)

    def test_sweep1_and_sweep2_refit_rail(self):
        from narwhal3d import bridge, sweep

        pts = [
            r3.Point3d(0, 0, 0),
            r3.Point3d(3, 1.5, 0),
            r3.Point3d(6, -1.0, 0),
            r3.Point3d(10, 0.5, 0),
        ]
        rail = r3.NurbsCurve.CreateControlPointCurve(pts, 3)
        fitted = bridge.refit_rail_curve(rail, 0.05)
        self.assertIsNotNone(fitted)
        self.assertTrue(fitted.IsValid)

        sec = _line((0, -0.5, 0), (0, 0.5, 0))
        s1 = sweep.sweep1(rail, sec, refit_tolerance=0.05)
        self.assertIsNotNone(s1)
        self.assertTrue(s1.IsValid)

        rail_b = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(p.X, p.Y + 4.0, p.Z) for p in pts], 3
        )
        sec2 = _line((0, 0, 0), (0, 4, 0))
        s2 = sweep.sweep2(rail, rail_b, sec2, refit_tolerance=0.05)
        self.assertIsNotNone(s2)
        self.assertTrue(s2.IsValid)

    def test_sweep1_and_sweep2_refuse_closed_and_point_by_name(self):
        from narwhal3d import sweep

        ra = _line((0, 0, 0), (10, 0, 0))
        rb = _line((0, 4, 0), (10, 4, 0))
        sec = _line((0, 0, 0), (0, 4, 0))

        with self.assertRaisesRegex(ValueError, "ClosedSweep.*not implemented"):
            sweep.sweep1(ra, sec, closed=True)
        with self.assertRaisesRegex(ValueError, "Point.*not implemented"):
            sweep.sweep1(ra, sec, end_point=(10, 0, 0))
        with self.assertRaisesRegex(ValueError, "ClosedSweep.*not implemented"):
            sweep.sweep2(ra, rb, sec, closed=True)
        with self.assertRaisesRegex(ValueError, "Point.*not implemented"):
            sweep.sweep2(ra, rb, sec, start_point=(0, 0, 0))


if __name__ == "__main__":
    unittest.main(verbosity=2)
