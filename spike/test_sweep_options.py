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

    def _make_stub_ctx(self, abs_tol=0.0025):
        return types.SimpleNamespace(
            added=[],
            cplane=None,
            model=types.SimpleNamespace(absolute_tolerance=lambda: abs_tol),
            selected_objects=lambda: [],
            select_by_names=lambda _names: None,
            selected_subobjects=lambda: [],
            clear_subobject_selection=lambda: None,
        )

    def test_sweep1_command_options_and_refusals(self):
        sc, restore = self._load_solid_commands_isolated()
        try:
            ctx = self._make_stub_ctx(abs_tol=0.0025)
            cmd = sc.Sweep1Cmd()
            cmd.begin(ctx)

            refit_opt = next(o for o in cmd.options if o.name == "RefitRail")
            self.assertEqual(refit_opt.kind, sys.modules["narwhal3d.options"].TOGGLE)
            self.assertIs(refit_opt.default, False)
            self.assertIs(cmd.opt["RefitRail"], False)
            self.assertEqual(cmd._refit_tolerance(ctx), 0.0)

            msg, done = cmd.feed("RefitRail=Yes", ctx)
            self.assertFalse(done)
            self.assertIs(cmd.opt["RefitRail"], True)
            self.assertAlmostEqual(cmd._refit_tolerance(ctx), 0.0025, places=12)

            recorded = []
            stub_sweep = types.ModuleType("narwhal3d.sweep")
            stub_sweep.sweep1 = lambda rail, sec, **kw: recorded.append((rail, sec, kw)) or "brep"
            sys.modules["narwhal3d.sweep"] = stub_sweep
            setattr(sys.modules["narwhal3d"], "sweep", stub_sweep)

            cmd._build(["rail_obj"], "sec_obj", ctx)
            self.assertEqual(len(recorded), 1)
            self.assertAlmostEqual(recorded[0][2]["refit_tolerance"], 0.0025, places=12)

            msg, done = cmd.feed("RefitRail=No", ctx)
            self.assertFalse(done)
            self.assertIs(cmd.opt["RefitRail"], False)
            cmd._build(["rail_obj"], "sec_obj", ctx)
            self.assertEqual(recorded[1][2]["refit_tolerance"], 0.0)

            cmd.feed("RefitRail=Yes", ctx)
            with self.assertRaisesRegex(ValueError, "RefitRail.*absolute tolerance"):
                cmd._refit_tolerance(types.SimpleNamespace(model=None))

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
            ctx = self._make_stub_ctx(abs_tol=0.005)
            cmd = sc.Sweep2Cmd()
            cmd.begin(ctx)

            self.assertFalse(cmd.opt["MaintainHeight"])
            msg, done = cmd.feed("MaintainHeight=Yes", ctx)
            self.assertFalse(done)
            self.assertTrue(cmd.opt["MaintainHeight"])

            refit_opt = next(o for o in cmd.options if o.name == "RefitRails")
            self.assertEqual(refit_opt.kind, sys.modules["narwhal3d.options"].TOGGLE)
            self.assertIs(refit_opt.default, False)
            self.assertIs(cmd.opt["RefitRails"], False)
            self.assertEqual(cmd._refit_tolerance(ctx), 0.0)

            msg, done = cmd.feed("RefitRails=Yes", ctx)
            self.assertFalse(done)
            self.assertIs(cmd.opt["RefitRails"], True)
            self.assertAlmostEqual(cmd._refit_tolerance(ctx), 0.005, places=12)

            recorded = []
            stub_sweep = types.ModuleType("narwhal3d.sweep")
            stub_sweep.sweep2 = (
                lambda ra, rb, sec, **kw: recorded.append((ra, rb, sec, kw)) or "brep"
            )
            sys.modules["narwhal3d.sweep"] = stub_sweep
            setattr(sys.modules["narwhal3d"], "sweep", stub_sweep)

            cmd._build(["ra", "rb"], "sec", ctx)
            self.assertEqual(len(recorded), 1)
            self.assertTrue(recorded[0][3]["maintain_height"])
            self.assertAlmostEqual(recorded[0][3]["refit_tolerance"], 0.005, places=12)

            msg, done = cmd.feed("RefitRails=No", ctx)
            self.assertFalse(done)
            self.assertIs(cmd.opt["RefitRails"], False)
            cmd._build(["ra", "rb"], "sec", ctx)
            self.assertEqual(recorded[1][3]["refit_tolerance"], 0.0)

            for opt_name in ("ClosedSweep", "Point", "ChainEdges"):
                msg, done = cmd.feed(opt_name, ctx)
                self.assertFalse(done)
                self.assertIn("not implemented", msg.lower())
                self.assertEqual(ctx.added, [])
        finally:
            restore()

    def test_sweep1_refit_rail_keeps_exact_occt_route(self):
        from narwhal3d import sweep

        orig_rail = object()
        refit_rail = object()
        sec = object()
        exact_brep = object()
        loft_brep = object()

        refit_calls = []
        occt_calls = []
        section_calls = []
        loft_calls = []

        stub_bridge = types.SimpleNamespace(
            refit_rail_curve=lambda r, tol: (refit_calls.append((r, tol)), refit_rail)[1],
            loft_brep=lambda secs, **kw: (loft_calls.append((secs, kw)), loft_brep)[1],
        )

        orig_bridge = sweep._bridge
        orig_occt = sweep._sweep1_occt
        orig_sections = sweep.sweep1_sections
        try:
            sweep._bridge = lambda: stub_bridge
            sweep._sweep1_occt = lambda r, s, st, up: (
                occt_calls.append((r, s, st, up)),
                exact_brep,
            )[1]
            sweep.sweep1_sections = lambda *a, **kw: (
                section_calls.append((a, kw)),
                ["sec0", "sec1"],
            )[1]

            out = sweep.sweep1(orig_rail, sec, refit_tolerance=0.01)
            self.assertIs(out, exact_brep)
            self.assertEqual(refit_calls, [(orig_rail, 0.01)])
            self.assertEqual(occt_calls, [(refit_rail, sec, "freeform", None)])
            self.assertEqual(section_calls, [])
            self.assertEqual(loft_calls, [])

            # When the exact route refuses (e.g., OCCT unavailable), never fall back to loft.
            def _refuse(*_a, **_kw):
                raise sweep.ExactSweepRefused("sweep1", "kernel unavailable")

            sweep._sweep1_occt = _refuse
            with self.assertRaises(sweep.ExactSweepRefused):
                sweep.sweep1(orig_rail, sec, refit_tolerance=0.01)
            self.assertEqual(loft_calls, [])

            # When the exact route does not apply (returns None, e.g. non-planar rail),
            # pass the already-refit rail to sweep1_sections without refitting a second time.
            refit_calls.clear()
            sweep._sweep1_occt = lambda *_a, **_kw: None
            out2 = sweep.sweep1(orig_rail, sec, refit_tolerance=0.01)
            self.assertIs(out2, loft_brep)
            self.assertEqual(refit_calls, [(orig_rail, 0.01)])
            self.assertEqual(len(section_calls), 1)
            self.assertIs(section_calls[0][0][0], refit_rail)
            self.assertNotIn("refit_tolerance", section_calls[0][1])
        finally:
            sweep._bridge = orig_bridge
            sweep._sweep1_occt = orig_occt
            sweep.sweep1_sections = orig_sections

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
        from narwhal3d import bridge, kernel, rebuild, sweep

        tol = 0.01  # model absolute tolerance
        # Degree-2 parabolic NURBS rail (planar, non-cubic): returning it unchanged fails
        # both the degree-3 check and the control-point count check.
        pts = [
            r3.Point3d(0, 0, 0),
            r3.Point3d(5, 4, 0),
            r3.Point3d(10, 0, 0),
        ]
        rail = r3.NurbsCurve.CreateControlPointCurve(pts, 2)
        self.assertEqual(rail.Degree, 2)

        fitted = bridge.refit_rail_curve(rail, tol)
        self.assertIsNotNone(fitted)
        self.assertTrue(fitted.IsValid)
        self.assertIsNot(fitted, rail)
        self.assertIsInstance(fitted, r3.NurbsCurve)
        self.assertEqual(fitted.Degree, 3)
        self.assertGreaterEqual(len(fitted.Points), 8)
        dev = rebuild.max_deviation(rail, fitted)
        self.assertLessEqual(dev, tol)

        # Sweep1 with RefitRail enabled must sweep EXACTLY along the refit cubic NURBS rail
        # via _sweep1_occt (never downgrading to a sampled loft).
        sec = _line((0, -0.5, 0), (0, 0.5, 0))
        if bridge._occt() is not None:
            s1 = sweep.sweep1(rail, sec, refit_tolerance=tol)
            self.assertIsNotNone(s1)
            self.assertTrue(s1.IsValid)
            recipe = kernel.recipe_of(s1)
            self.assertIsNotNone(recipe)
            self.assertEqual(recipe.get("kind"), "sweep1")
            self.assertEqual(recipe["rail"]["ctype"], "nurbs")
            self.assertEqual(recipe["rail"]["degree"], 3)
            self.assertEqual(len(recipe["rail"]["poles"]), len(fitted.Points))

            # Circle along a quarter-circle arc with RefitRail enabled also stays on the
            # exact OCCT sweep1 route (never replaced by a sampled brep_data loft).
            arc = r3.NurbsCurve.CreateFromArc(
                r3.Arc(r3.Point3d(10, 0, 0), r3.Vector3d(0, 1, 0), r3.Point3d(0, 10, 0))
            )
            circ = r3.Circle(
                r3.Plane(r3.Point3d(10, 0, 0), r3.Vector3d(1, 0, 0), r3.Vector3d(0, 0, 1)),
                1.0,
            ).ToNurbsCurve()
            s1_arc = sweep.sweep1(arc, circ, refit_tolerance=tol)
            self.assertIsNotNone(s1_arc)
            self.assertTrue(s1_arc.IsValid)
            arc_recipe = kernel.recipe_of(s1_arc)
            self.assertIsNotNone(arc_recipe)
            self.assertEqual(arc_recipe.get("kind"), "sweep1")
            self.assertEqual(arc_recipe["rail"]["ctype"], "nurbs")
            self.assertEqual(arc_recipe["rail"]["degree"], 3)
        else:
            with self.assertRaises(sweep.ExactSweepRefused):
                sweep.sweep1(rail, sec, refit_tolerance=tol)

        # Sweep2 with RefitRails enabled refits both rails to degree-3 NURBS within tolerance
        # and builds the sweep on the refit rails.
        rail_b = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(p.X, p.Y + 4.0, p.Z) for p in pts], 2
        )
        sec2 = _line((0, 0, 0), (0, 4, 0))
        refit_log = []
        real_refit = bridge.refit_rail_curve

        def _spy_refit(r, t):
            out = real_refit(r, t)
            refit_log.append((r, t, out))
            return out

        bridge.refit_rail_curve = _spy_refit
        try:
            s2 = sweep.sweep2(rail, rail_b, sec2, refit_tolerance=tol)
        finally:
            bridge.refit_rail_curve = real_refit
        self.assertIsNotNone(s2)
        self.assertTrue(s2.IsValid)
        self.assertEqual(len(s2.Faces), 1)
        self.assertEqual(len(refit_log), 2)
        for r_in, t_in, r_out in refit_log:
            self.assertAlmostEqual(t_in, tol, places=12)
            self.assertIsNot(r_out, r_in)
            self.assertEqual(r_out.Degree, 3)
            self.assertLessEqual(rebuild.max_deviation(r_in, r_out), tol)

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
