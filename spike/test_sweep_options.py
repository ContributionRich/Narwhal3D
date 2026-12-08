"""Parity, FFI boundary, command-option, and refusal tests for Sweep1/Sweep2 options.

Standalone tests verify ``narwhal3d.native_sweep_options`` and the C ABI exports
in ``narwhal_pure_core`` directly against the compiled shared library (DLL/SO)
with an independent oracle, plus ``Sweep1Cmd`` / ``Sweep2Cmd`` option wiring and
refusal contracts (with isolated mocks when ``rhino3dm`` is unavailable).
"""
from __future__ import annotations

import ctypes
import importlib.util
import math
import os
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [str(ROOT / "narwhal3d")]
    _pkg.__package__ = "narwhal3d"
    sys.modules["narwhal3d"] = _pkg

from narwhal3d import native_sweep_options  # noqa: E402

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _oracle_blend(u: float, mode: str) -> float:
    u = max(0.0, min(1.0, u))
    if mode == "Global":
        return u
    return u * u * (3.0 - 2.0 * u)


def _oracle_scales(
    station_count,
    *,
    rail_count=1,
    base_span=1.0,
    station_spans=None,
    maintain_height=False,
    has_start_point=False,
    has_end_point=False,
    shape_blending="Local",
):
    out = []
    denom = float(station_count - 1)
    for i in range(station_count):
        t = i / denom
        if not has_start_point and not has_end_point:
            taper = 1.0
        elif has_start_point and not has_end_point:
            taper = _oracle_blend(t, shape_blending)
        elif not has_start_point and has_end_point:
            taper = _oracle_blend(1.0 - t, shape_blending)
        else:
            u = 2.0 * t if t <= 0.5 else 2.0 * (1.0 - t)
            taper = _oracle_blend(u, shape_blending)
        if rail_count == 2:
            w = station_spans[i] / base_span
            wx, wy, wz = (w, 1.0, 1.0) if maintain_height else (w, w, w)
        else:
            wx, wy, wz = (1.0, 1.0, 1.0)
        out.append((wx * taper, wy * taper, wz * taper))
    return out


class SweepOptionsNativeTests(unittest.TestCase):
    def setUp(self):
        native_sweep_options._reset_for_tests()

    def test_parse_shape_blending_valid_and_invalid(self):
        self.assertEqual(native_sweep_options.parse_shape_blending("Local"), "Local")
        self.assertEqual(native_sweep_options.parse_shape_blending("local"), "Local")
        self.assertEqual(native_sweep_options.parse_shape_blending("  Global "), "Global")
        for bad in ("", "Smooth", "Cubic", "Linear", "Loc"):
            with self.subTest(bad=bad):
                with self.assertRaises(ValueError):
                    native_sweep_options.parse_shape_blending(bad)

    def test_validate_sweep1_and_sweep2_rules(self):
        before = native_sweep_options._native_calls
        p1 = native_sweep_options.validate_sweep_options(
            rail_count=1, rail_a_closed=False, section_count=1
        )
        self.assertGreater(native_sweep_options._native_calls, before)
        self.assertEqual(p1.rail_count, 1)
        self.assertFalse(p1.closed_sweep)
        self.assertFalse(p1.maintain_height)
        self.assertEqual(p1.shape_blending, "Local")
        self.assertFalse(p1.refit_enabled)
        self.assertEqual(p1.refit_tolerance, 0.0)

        # ClosedSweep requires closed rail(s).
        with self.assertRaisesRegex(ValueError, "ClosedSweep"):
            native_sweep_options.validate_sweep_options(
                rail_count=1, rail_a_closed=False, closed_sweep=True
            )
        p1_closed = native_sweep_options.validate_sweep_options(
            rail_count=1, rail_a_closed=True, closed_sweep=True
        )
        self.assertTrue(p1_closed.closed_sweep)

        with self.assertRaisesRegex(ValueError, "ClosedSweep"):
            native_sweep_options.validate_sweep_options(
                rail_count=2, rail_a_closed=True, rail_b_closed=False, closed_sweep=True
            )
        p2_closed = native_sweep_options.validate_sweep_options(
            rail_count=2, rail_a_closed=True, rail_b_closed=True, closed_sweep=True
        )
        self.assertTrue(p2_closed.closed_sweep)

        # ClosedSweep + Point refused.
        with self.assertRaisesRegex(ValueError, "Point"):
            native_sweep_options.validate_sweep_options(
                rail_count=1, rail_a_closed=True, closed_sweep=True, has_start_point=True
            )
        with self.assertRaisesRegex(ValueError, "Point"):
            native_sweep_options.validate_sweep_options(
                rail_count=2, rail_a_closed=True, rail_b_closed=True,
                closed_sweep=True, has_end_point=True
            )

        # All-point sweep (0 curve sections) refused.
        with self.assertRaisesRegex(ValueError, "all-point"):
            native_sweep_options.validate_sweep_options(
                rail_count=1, rail_a_closed=False, section_count=0,
                has_start_point=True, has_end_point=True
            )

        # MaintainHeight valid for Sweep2, refused for Sweep1.
        with self.assertRaisesRegex(ValueError, "MaintainHeight"):
            native_sweep_options.validate_sweep_options(
                rail_count=1, rail_a_closed=False, maintain_height=True
            )
        p2_mh = native_sweep_options.validate_sweep_options(
            rail_count=2, rail_a_closed=False, rail_b_closed=False,
            maintain_height=True, shape_blending="Global", refit_tolerance=0.025
        )
        self.assertTrue(p2_mh.maintain_height)
        self.assertEqual(p2_mh.shape_blending, "Global")
        self.assertTrue(p2_mh.refit_enabled)
        self.assertAlmostEqual(p2_mh.refit_tolerance, 0.025, places=15)

        # Refit tolerance bounds.
        for bad_tol in (-0.1, -1e-9, math.nan, math.inf, -math.inf, 1e9):
            with self.subTest(bad_tol=bad_tol):
                with self.assertRaisesRegex(ValueError, "Refit"):
                    native_sweep_options.validate_sweep_options(
                        rail_count=1, rail_a_closed=False, refit_tolerance=bad_tol
                    )

    def test_station_scales_parity_with_oracle(self):
        spans = [4.0, 5.0, 6.0, 7.0, 8.0]
        for mh in (False, True):
            for blending in ("Local", "Global"):
                for sp, ep in ((False, False), (True, False), (False, True), (True, True)):
                    with self.subTest(mh=mh, blending=blending, sp=sp, ep=ep):
                        got = native_sweep_options.compute_station_scales(
                            len(spans),
                            rail_count=2,
                            base_span=4.0,
                            station_spans=spans,
                            maintain_height=mh,
                            has_start_point=sp,
                            has_end_point=ep,
                            shape_blending=blending,
                        )
                        want = _oracle_scales(
                            len(spans),
                            rail_count=2,
                            base_span=4.0,
                            station_spans=spans,
                            maintain_height=mh,
                            has_start_point=sp,
                            has_end_point=ep,
                            shape_blending=blending,
                        )
                        self.assertEqual(len(got), len(want))
                        for g_row, w_row in zip(got, want):
                            for gv, wv in zip(g_row, w_row):
                                self.assertAlmostEqual(gv, wv, places=14)

    def test_refit_budget_and_refusals(self):
        pts_coarse = native_sweep_options.refit_initial_point_count(10.0, 0.5)
        pts_fine = native_sweep_options.refit_initial_point_count(10.0, 1e-4)
        self.assertGreaterEqual(pts_coarse, 8)
        self.assertLessEqual(pts_fine, 128)
        self.assertGreater(pts_fine, pts_coarse)
        for bad_len, bad_tol in ((0.0, 0.01), (-5.0, 0.01), (10.0, 0.0), (10.0, -0.01), (10.0, math.nan)):
            with self.assertRaises(ValueError):
                native_sweep_options.refit_initial_point_count(bad_len, bad_tol)

    def test_direct_c_abi_short_buffer_and_no_fallback(self):
        bundle = native_sweep_options._binding()
        fn = bundle["scales"]
        spans = (ctypes.c_double * 3)(2.0, 4.0, 6.0)
        sentinel = 777.0
        out = (ctypes.c_double * 9)(*([sentinel] * 9))
        out_len = ctypes.c_size_t(0xDEAD)

        # Short buffer returns 1, sets out_len=9, never writes out.
        rc = fn(3, 2, 2.0, spans, 3, 1, 0, 0, 0, out, 4, ctypes.byref(out_len))
        self.assertEqual(rc, 1)
        self.assertEqual(out_len.value, 9)
        self.assertEqual(list(out), [sentinel] * 9)

        # Invalid bool flag (2) returns -1 without writing out_len or out.
        out_len.value = 0xBEEF
        rc_bad = fn(3, 2, 2.0, spans, 3, 2, 0, 0, 0, out, 9, ctypes.byref(out_len))
        self.assertEqual(rc_bad, -1)
        self.assertEqual(out_len.value, 0xBEEF)
        self.assertEqual(list(out), [sentinel] * 9)

        # Missing or empty NARWHAL_PURE_CORE raises NativeSweepOptionsError (no Python fallback).
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}, clear=False):
            native_sweep_options._reset_for_tests()
            with self.assertRaises(native_sweep_options.NativeSweepOptionsError):
                native_sweep_options.require_support()
        with tempfile.TemporaryDirectory() as tmp:
            missing = str(Path(tmp) / "missing_pure_core.dll")
            with patch.dict(os.environ, {"NARWHAL_PURE_CORE": missing}, clear=False):
                native_sweep_options._reset_for_tests()
                with self.assertRaises(native_sweep_options.NativeSweepOptionsError):
                    native_sweep_options.require_support()
        native_sweep_options._reset_for_tests()


class SweepCommandOptionsTests(unittest.TestCase):
    """Verify Sweep1Cmd and Sweep2Cmd option wiring with full sys.modules/pkg isolation.

    Always runs against isolated stubs (independent of whether ``rhino3dm`` is
    installed in the host interpreter) and restores BOTH ``sys.modules`` AND
    ``narwhal3d`` package attributes on exit.
    """

    def _load_solid_commands_isolated(self):
        """Load ``narwhal3d.solid_commands`` against deterministic isolated stubs,
        returning ``(solid_commands, restore_fn)`` that cleanly restores BOTH
        ``sys.modules`` AND ``narwhal3d`` package attributes."""
        saved_modules = dict(sys.modules)
        pkg = sys.modules.get("narwhal3d")
        saved_pkg_attrs = dict(vars(pkg)) if pkg is not None else None

        def restore():
            for name in list(sys.modules.keys()):
                if name not in saved_modules:
                    sys.modules.pop(name, None)
            for name, mod in saved_modules.items():
                sys.modules[name] = mod
            if pkg is not None and saved_pkg_attrs is not None:
                for attr in list(vars(pkg).keys()):
                    if attr not in saved_pkg_attrs:
                        delattr(pkg, attr)
                for attr, val in saved_pkg_attrs.items():
                    setattr(pkg, attr, val)

        try:
            # Unconditionally install isolated stubs so command-wiring tests behave
            # identically on Windows (no rhino3dm) and Linux CI (rhino3dm present).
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

            # Minimal Command base matching narwhal3d.commands.Command's option/step flow.
            stub_cmds = types.ModuleType("narwhal3d.commands")
            stub_cmds.POINT = "point"
            stub_cmds.OBJECTS = "objects"
            stub_cmds.OBJECTS_MULTI = "objects_multi"
            stub_cmds.NUMBER = "number"
            stub_cmds.DISTANCE = "distance"
            stub_cmds.COMMANDS = {}
            stub_cmds._num = lambda v: f"{v:g}"
            stub_cmds.HeightAxisMixin = type("HeightAxisMixin", (), {})

            def _parse_point(text, _cplane=None, last=None):
                rel = text.startswith(("r", "R", "@"))
                body = text[1:] if rel else text
                parts = [float(p.strip()) for p in body.split(",")]
                if len(parts) == 2:
                    parts.append(0.0)
                if len(parts) != 3 or not all(math.isfinite(x) for x in parts):
                    raise ValueError(f"bad point {text!r}")
                if rel:
                    base = last or (0.0, 0.0, 0.0)
                    return tuple(b + d for b, d in zip(base, parts))
                return tuple(parts)

            stub_cmds.parse_point = _parse_point
            stub_cmds.parse_number = float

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

                def _active_cplane(self, _ctx):
                    return None

                def _last_point(self):
                    return None

                def on_mode(self, name, _ctx):
                    return f"{self.name}: the {name} option is not implemented yet", False

                def on_option_set(self, _option, _value, _ctx):
                    return None

                def feed(self, text, ctx):
                    return self._feed(text, ctx)

                def _feed(self, text, ctx):
                    text = (text or "").strip()
                    if self.pending_option is not None:
                        opt = self.pending_option
                        if not text:
                            self.pending_option = None
                            return f"{opt.name} unchanged", False
                        val, err = opts_mod.coerce(opt, text)
                        if err:
                            return err, False
                        self.opt[opt.name] = val
                        self.pending_option = None
                        hook = self.on_option_set(opt, val, ctx)
                        return hook if hook is not None else (f"{opt.name}={val}", False)
                    m = opts_mod.match(text, self.options, self.opt)
                    if m.status == opts_mod.BRANCH:
                        return self.on_mode(m.option.name, ctx)
                    if m.status == opts_mod.SET:
                        self.opt[m.option.name] = m.value
                        hook = self.on_option_set(m.option, m.value, ctx)
                        return hook if hook is not None else (f"{m.option.name}={m.value}", False)
                    if m.status == opts_mod.NEEDS_VALUE:
                        self.pending_option = m.option
                        return f"{m.option.name}:", False
                    if m.status in (opts_mod.INVALID, opts_mod.AMBIGUOUS):
                        return m.message, False
                    kind = self.steps[self.step_index][1]
                    if kind == stub_cmds.OBJECTS:
                        return self._feed_objects_step(text, ctx)
                    if kind == stub_cmds.OBJECTS_MULTI:
                        return self._feed_objects_multi_step(text, ctx)
                    return None, False

            stub_cmds.Command = _BaseCmd
            sys.modules["narwhal3d.commands"] = stub_cmds
            setattr(pkg, "commands", stub_cmds)

            for stub_name in ("bridge", "kernel", "curve_inputs", "cplane", "solid_previews", "state"):
                m = types.ModuleType(f"narwhal3d.{stub_name}")
                if stub_name == "curve_inputs":
                    m.CurveInputError = type("CurveInputError", (Exception,), {})
                    m.PickSequence = type(
                        "PickSequence",
                        (),
                        {
                            "__init__": lambda self: (
                                setattr(self, "picks", [])
                                or setattr(self, "error", None)
                                or setattr(self, "stamp", None)
                            )
                        },
                    )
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

    def test_sweep1_and_sweep2_option_contracts_and_forwarding(self):
        sc, restore = self._load_solid_commands_isolated()
        try:
            s1_names = {o.name for o in sc.Sweep1Cmd.options}
            s2_names = {o.name for o in sc.Sweep2Cmd.options}
            self.assertEqual(
                s1_names,
                {"Freeform", "Roadlike", "Point", "ClosedSweep", "ShapeBlending",
                 "RefitRail", "ChainEdges", "UntrimmedMiters"},
            )
            self.assertEqual(
                s2_names,
                {"Point", "MaintainHeight", "ClosedSweep", "ShapeBlending",
                 "RefitRails", "ChainEdges"},
            )

            class _FakeCtx:
                def __init__(self, curves):
                    self.curves = curves
                    self.added = []
                    settings = types.SimpleNamespace(
                        ModelUnitSystem=0,
                        ModelAbsoluteTolerance=1e-3,
                        ModelRelativeTolerance=1e-2,
                        ModelAngleToleranceRadians=0.017,
                    )
                    self.model = types.SimpleNamespace(
                        path=None,
                        current_layer_index=0,
                        file=types.SimpleNamespace(Objects=[], Settings=settings),
                    )

                def add_geometry(self, geom, label):
                    self.added.append((label, geom))
                    return "id", f"{label}1"

            closed_rail = types.SimpleNamespace(IsClosed=True)
            open_rail = types.SimpleNamespace(IsClosed=False)
            section = types.SimpleNamespace(IsClosed=False)
            ctx = _FakeCtx({"R1": closed_rail, "R2": closed_rail, "ROpen": open_rail, "Sec": section})

            # Explicit named refusals for ChainEdges and UntrimmedMiters.
            for cls, opt in ((sc.Sweep1Cmd, "ChainEdges"), (sc.Sweep1Cmd, "UntrimmedMiters"),
                             (sc.Sweep2Cmd, "ChainEdges")):
                cmd = cls()
                msg, done = cmd.feed(opt, ctx)
                self.assertFalse(done)
                self.assertIn("not implemented", msg)
                self.assertEqual(ctx.added, [])

            # ClosedSweep + Point conflict refused in both orders.
            cmd1 = sc.Sweep1Cmd()
            cmd1.feed("ClosedSweep=Yes", ctx)
            msg, done = cmd1.feed("Point", ctx)
            self.assertFalse(done)
            self.assertIn("ClosedSweep", msg)
            self.assertFalse(cmd1._awaiting_point)

            cmd1b = sc.Sweep1Cmd()
            self.assertTrue(cmd1b.mouse_selection_active())
            msg, _ = cmd1b.feed("Point", ctx)
            self.assertIn("Pick sweep apex point", msg)
            self.assertFalse(cmd1b.mouse_selection_active())
            msg, _ = cmd1b.feed("0,0,5", ctx)
            self.assertEqual(cmd1b._start_point, (0.0, 0.0, 5.0))
            self.assertTrue(cmd1b.mouse_selection_active())
            msg, done = cmd1b.feed("ClosedSweep=Yes", ctx)
            self.assertFalse(done)
            self.assertIn("ClosedSweep", msg)
            self.assertFalse(cmd1b.opt["ClosedSweep"])

            # Invalid RefitRail / RefitRails refused and reverted to 0.0.
            cmd_refit = sc.Sweep2Cmd()
            msg, done = cmd_refit.feed("RefitRails=-0.5", ctx)
            self.assertFalse(done)
            self.assertIn("Refit", msg)
            self.assertEqual(cmd_refit.opt["RefitRails"], 0.0)

            # All-point sweep (Point without section curve) refused cleanly.
            cmd_pts = sc.Sweep1Cmd()
            cmd_pts.feed("ROpen", ctx)
            cmd_pts.feed("Point", ctx)
            cmd_pts.feed("0,0,5", ctx)
            cmd_pts.feed("Point", ctx)
            cmd_pts.feed("r0,0,10", ctx)
            self.assertEqual(cmd_pts._start_point, (0.0, 0.0, 5.0))
            self.assertEqual(cmd_pts._end_point, (0.0, 0.0, 15.0))
            got = cmd_pts._curves(ctx)
            self.assertIsInstance(got, str)
            self.assertIn("all-point", got)

            # Forwarding Sweep2 options into sweep.sweep2.
            captured = {}
            fake_brep = sys.modules["rhino3dm"].Brep()
            fake_sweep = types.ModuleType("narwhal3d.sweep")

            def _fake_sweep2(ra, rb, sec, **kw):
                captured["sweep2"] = (ra, rb, sec, kw)
                return fake_brep

            def _fake_sweep1(r, sec, **kw):
                captured["sweep1"] = (r, sec, kw)
                return fake_brep

            fake_sweep.sweep1 = _fake_sweep1
            fake_sweep.sweep2 = _fake_sweep2
            sys.modules["narwhal3d.sweep"] = fake_sweep
            setattr(sys.modules["narwhal3d"], "sweep", fake_sweep)

            cmd2 = sc.Sweep2Cmd()
            cmd2.feed("MaintainHeight=Yes", ctx)
            cmd2.feed("ClosedSweep=Yes", ctx)
            cmd2.feed("ShapeBlending=Global", ctx)
            cmd2.feed("RefitRails=0.05", ctx)
            cmd2.feed("R1", ctx)
            cmd2.feed("R2", ctx)
            cmd2.feed("Sec", ctx)
            msg, done = cmd2.feed("", ctx)
            self.assertTrue(done)
            self.assertEqual(len(ctx.added), 1)
            self.assertEqual(
                captured["sweep2"][3],
                {
                    "maintain_height": True,
                    "closed": True,
                    "start_point": None,
                    "end_point": None,
                    "shape_blending": "Global",
                    "refit_tolerance": 0.05,
                },
            )

            # Forwarding Sweep1 options (Point + ShapeBlending=Global + RefitRail).
            cmd1c = sc.Sweep1Cmd()
            cmd1c.feed("ROpen", ctx)
            cmd1c.feed("ShapeBlending=Global", ctx)
            cmd1c.feed("RefitRail=0.02", ctx)
            cmd1c.feed("Point", ctx)
            cmd1c.feed("1,2,3", ctx)
            cmd1c.feed("Sec", ctx)
            msg, done = cmd1c.feed("", ctx)
            self.assertTrue(done)
            self.assertEqual(
                captured["sweep1"][2],
                {
                    "style": "Freeform",
                    "closed": False,
                    "start_point": (1.0, 2.0, 3.0),
                    "end_point": None,
                    "shape_blending": "Global",
                    "refit_tolerance": 0.02,
                },
            )
        finally:
            restore()


@unittest.skipUnless(_HAVE_RHINO3DM, "requires rhino3dm for live geometry checks")
class SweepLiveGeometryTests(unittest.TestCase):
    """Live rhino3dm geometry checks for Sweep1/Sweep2 options (runs on Linux CI)."""

    def test_sweep1_closed_point_blending_and_refit_live(self):
        from narwhal3d import bridge, sweep

        rail_line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 10)).ToNurbsCurve()
        circ = r3.Circle(r3.Point3d(0, 0, 0), 2.0).ToNurbsCurve()

        # ClosedSweep on open rail refused; on closed rail succeeds with zero seam gap.
        with self.assertRaisesRegex(ValueError, "ClosedSweep"):
            sweep.sweep1(rail_line, circ, closed=True)
        rail_closed = r3.Circle(r3.Point3d(0, 0, 0), 6.0).ToNurbsCurve()
        sec_closed = r3.Circle(r3.Point3d(6, 0, 0), 1.0).ToNurbsCurve()
        csecs = sweep.sweep1_sections(rail_closed, sec_closed, style="Freeform", closed=True)
        seam = math.dist(
            (csecs[0].PointAtStart.X, csecs[0].PointAtStart.Y, csecs[0].PointAtStart.Z),
            (csecs[-1].PointAtStart.X, csecs[-1].PointAtStart.Y, csecs[-1].PointAtStart.Z),
        )
        self.assertLess(seam, 1e-6)
        cbrep = sweep.sweep1(rail_closed, sec_closed, style="Freeform", closed=True)
        self.assertIsNotNone(cbrep)
        self.assertTrue(cbrep.IsValid)

        # Point taper with ShapeBlending=Local vs Global produces distinct interior radii.
        secs_local = sweep.sweep1_sections(
            rail_line, circ, stations=9, start_point=(0, 0, 0), shape_blending="Local"
        )
        secs_global = sweep.sweep1_sections(
            rail_line, circ, stations=9, start_point=(0, 0, 0), shape_blending="Global"
        )
        bb_l = secs_local[2].GetBoundingBox()
        bb_g = secs_global[2].GetBoundingBox()
        self.assertNotAlmostEqual(bb_l.Max.X - bb_l.Min.X, bb_g.Max.X - bb_g.Min.X, places=2)

        # RefitRail fits a curved rail within tolerance and produces a valid Brep.
        curved = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(0, 0, 0), r3.Point3d(0, 0, 5), r3.Point3d(5, 0, 10), r3.Point3d(10, 0, 10)],
            3,
        )
        fitted = bridge.refit_rail_curve(curved, 0.05)
        self.assertIsNotNone(fitted)
        self.assertTrue(fitted.IsValid)
        s1_refit = sweep.sweep1(curved, circ, refit_tolerance=0.05)
        self.assertIsNotNone(s1_refit)
        self.assertTrue(s1_refit.IsValid)


if __name__ == "__main__":
    unittest.main(verbosity=2)
