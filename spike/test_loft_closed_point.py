"""Focused verification for Loft Closed=Yes and Point options (Issue #53).

Runs everywhere with Python 3.13 + ``narwhal_pure_core`` (DLL ABI, sentinel
and protocol safety, closed periodic skin parity against ``interpolate``,
refusal contracts, and ``LoftCmd`` command/Undo flow). When ``rhino3dm`` and
``OCP`` are installed (Linux CI / bundled Blender), also verifies exact
NURBS periodicity, seam placement, singular apexes, degenerate OCCT edges,
and durable ``brep_data`` recipes.
"""
from __future__ import annotations

import ctypes
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

if "NARWHAL_PURE_CORE" not in os.environ:
    for candidate in (
        ROOT / "native/pure_core/target/release/narwhal_pure_core.dll",
        ROOT / "native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so",
        ROOT / "native/pure_core/target/release/libnarwhal_pure_core.so",
    ):
        if candidate.is_file():
            os.environ["NARWHAL_PURE_CORE"] = str(candidate)
            break


def _ensure_package():
    if "narwhal3d" not in sys.modules:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules["narwhal3d"] = pkg


def _load(name, relpath):
    _ensure_package()
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, ROOT / relpath)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


native_loft = _load("narwhal3d.native_loft", "narwhal3d/native_loft.py")
native_interpolate = _load("narwhal3d.native_interpolate", "narwhal3d/native_interpolate.py")
interp = _load("narwhal3d.interpolate", "narwhal3d/interpolate.py")
opts = _load("narwhal3d.options", "narwhal3d/options.py")

try:
    import rhino3dm as r3
    HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    HAVE_RHINO3DM = False

try:
    from narwhal3d.kernel import occt_backend as ob
    HAVE_OCCT = ob.available()
except Exception:
    ob = None
    HAVE_OCCT = False


def _sec(
    closed=False,
    domain=(0.0, 1.0),
    points=((0.0, 0.0, 0.0, 1.0), (1.0, 0.0, 0.0, 1.0)),
    is_homogeneous=True,
):
    return (closed, domain, points, is_homogeneous)


class NativeLoftAbiTests(unittest.TestCase):
    def setUp(self):
        native_loft._reset_for_tests()

    def tearDown(self):
        native_loft._reset_for_tests()

    def test_plan_closed_and_point_validation_rules(self):
        before = native_loft._native_calls
        plan = native_loft.plan_loft("Normal", True, None, None, [_sec(False), _sec(False), _sec(False)])
        self.assertEqual(native_loft._native_calls, before + 1)
        self.assertEqual(plan.degree_v, 3)
        self.assertTrue(plan.is_periodic_v)
        self.assertEqual(plan.row_tags, (0, 1, 2))
        self.assertEqual(plan.knots_v, ())

        loose_plan = native_loft.plan_loft(
            "Loose", True, None, None, [_sec(True), _sec(True), _sec(True), _sec(True)]
        )
        self.assertEqual(loose_plan.degree_v, 3)
        self.assertTrue(loose_plan.is_periodic_v)
        self.assertEqual(loose_plan.row_tags, (0, 1, 2, 3, 0, 1, 2))
        self.assertEqual(loose_plan.knots_v, (0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0))

        straight_plan = native_loft.plan_loft(
            "Straight", True, None, None, [_sec(False), _sec(False), _sec(False)]
        )
        self.assertEqual(straight_plan.degree_v, 1)
        self.assertFalse(straight_plan.is_periodic_v)
        self.assertEqual(straight_plan.row_tags, (0, 1, 2, 0))
        self.assertEqual(straight_plan.knots_v, (0.0, 1.0, 2.0, 3.0))

        taper_both = native_loft.plan_loft(
            "Normal", False, (0.0, 0.0, -4.0), (0.0, 0.0, 4.0), [_sec(True)]
        )
        self.assertEqual(taper_both.degree_v, 2)
        self.assertFalse(taper_both.is_periodic_v)
        self.assertEqual(taper_both.row_tags, (-1, 0, -2))

    def test_plan_refusals_cover_closed_min_incompatible_all_point_mixed_and_nonfinite(self):
        # Closed < 3 sections refused
        with self.assertRaisesRegex(native_loft.NativeLoftError, "at least 3"):
            native_loft.plan_loft("Normal", True, None, None, [_sec(False), _sec(False)])
        # Closed + Point refused
        with self.assertRaisesRegex(native_loft.NativeLoftError, "Closed|Point|closed"):
            native_loft.plan_loft(
                "Normal", True, None, (0.0, 0.0, 5.0), [_sec(True), _sec(True), _sec(True)]
            )
        with self.assertRaisesRegex(native_loft.NativeLoftError, "Closed|Point|closed"):
            native_loft.plan_loft(
                "Normal", True, (0.0, 0.0, 0.0), None, [_sec(True), _sec(True), _sec(True)]
            )
        # All-point (0 curves) refused
        with self.assertRaisesRegex(native_loft.NativeLoftError, "curve"):
            native_loft.plan_loft("Normal", False, (0.0, 0.0, 0.0), (0.0, 0.0, 5.0), [])
        # Single open curve without point refused
        with self.assertRaisesRegex(native_loft.NativeLoftError, "at least two"):
            native_loft.plan_loft("Normal", False, None, None, [_sec(False)])
        # Mixed open/closed curves refused
        with self.assertRaisesRegex(native_loft.NativeLoftError, "all open or all closed"):
            native_loft.plan_loft("Normal", False, None, None, [_sec(False), _sec(True)])
        # Non-finite coordinates refused
        for bad_pt in ((math.nan, 0.0, 0.0), (0.0, math.inf, 0.0), (True, 0.0, 0.0)):
            with self.assertRaises(native_loft.NativeLoftError):
                native_loft.plan_loft("Normal", False, None, bad_pt, [_sec(True)])

    def test_plan_section_domain_and_dehomogenised_zero_length_refusals(self):
        # Rational curve with (2,4,6,w=2) and (1,2,3,w=1) collapses to (1,2,3).
        collapsed_rat = _sec(False, (0.0, 1.0), ((2.0, 4.0, 6.0, 2.0), (1.0, 2.0, 3.0, 1.0)), True)
        with self.assertRaisesRegex(native_loft.NativeLoftError, r"loft section 2 is degenerate \(zero length\)"):
            native_loft.plan_loft("Normal", False, None, None, [_sec(False), collapsed_rat])

        # Converse & 1e-12 threshold: (1,0,0,1) vs (2,0,0,2) refused; (0,0,0,1) vs (1e-9,0,0,1) accepted.
        collapsed_x = _sec(False, (0.0, 1.0), ((1.0, 0.0, 0.0, 1.0), (2.0, 0.0, 0.0, 2.0)), True)
        with self.assertRaisesRegex(native_loft.NativeLoftError, r"loft section 1 is degenerate \(zero length\)"):
            native_loft.plan_loft("Normal", False, None, None, [collapsed_x, _sec(False)])
        tiny_ok = _sec(False, (0.0, 1.0), ((0.0, 0.0, 0.0, 1.0), (1e-9, 0.0, 0.0, 1.0)), True)
        plan = native_loft.plan_loft("Normal", False, None, None, [tiny_ok, _sec(False)])
        self.assertEqual(plan.row_tags, (0, 1))

        # Invalid domain bounds report 1-based section index.
        for bad_dom in ((1.0, 1.0), (2.0, 1.0), (math.nan, 1.0), (0.0, math.inf)):
            bad_sec = _sec(False, bad_dom, ((0.0, 0.0, 0.0), (1.0, 0.0, 0.0)), False)
            with self.assertRaisesRegex(native_loft.NativeLoftError, "loft section 2 has an invalid domain"):
                native_loft.plan_loft("Normal", False, None, None, [_sec(False), bad_sec])

        # Non-NURBS Euclidean samples path.
        collapsed_samples = _sec(False, (0.0, 1.0), ((4.0, 5.0, 6.0), (4.0, 5.0, 6.0)), False)
        with self.assertRaisesRegex(native_loft.NativeLoftError, r"loft section 1 is degenerate \(zero length\)"):
            native_loft.plan_loft("Normal", False, None, None, [collapsed_samples, _sec(False)])

    def test_closed_skin_matches_periodic_curve_interpolation_across_styles(self):
        ring = [
            (8.0, 0.0, 0.0),
            (0.0, 11.0, 1.5),
            (-7.0, 0.0, 0.5),
            (0.0, -9.5, -1.0),
            (4.0, -4.0, 0.25),
        ]
        for style, interp_style in (("Normal", "Chord"), ("Tight", "SqrtChrd"), ("Uniform", "Uniform")):
            with self.subTest(style=style):
                before = native_loft._native_calls
                net, knots, deg = native_loft.closed_skin_control_net([[p] for p in ring], style=style)
                self.assertEqual(native_loft._native_calls, before + 1)
                self.assertEqual(deg, 3)
                expected_ctrl, expected_knots, expected_deg = interp.interpolate_points_periodic(
                    ring, style=interp_style
                )
                self.assertEqual(deg, expected_deg)
                self.assertEqual(len(knots), len(expected_knots))
                for ka, kb in zip(knots, expected_knots):
                    self.assertAlmostEqual(ka, kb, places=12)
                self.assertEqual(len(net), 1)
                self.assertEqual(len(net[0]), len(expected_ctrl))
                for a, b in zip(net[0], expected_ctrl):
                    for ca, cb in zip(a, b):
                        self.assertAlmostEqual(ca, cb, places=12)

    def test_closed_skin_multicolumn_periodic_wrapping_and_refusals(self):
        # 4 rectangular-cross-section rings rotated around Z (width = 4).
        sections = [
            [(8.0, 0.0, -1.0), (12.0, 0.0, -1.0), (12.0, 0.0, 1.0), (8.0, 0.0, 1.0)],
            [(0.0, 8.0, -1.0), (0.0, 12.0, -1.0), (0.0, 12.0, 1.0), (0.0, 8.0, 1.0)],
            [(-8.0, 0.0, -1.0), (-12.0, 0.0, -1.0), (-12.0, 0.0, 1.0), (-8.0, 0.0, 1.0)],
            [(0.0, -8.0, -1.0), (0.0, -12.0, -1.0), (0.0, -12.0, 1.0), (0.0, -8.0, 1.0)],
        ]
        net, knots, deg = native_loft.closed_skin_control_net(sections, style="Normal")
        self.assertEqual(deg, 3)
        self.assertEqual(len(net), 4)
        self.assertEqual(len(knots), 4 + 7)
        for col in net:
            self.assertEqual(len(col), 4 + 3)
            for w in range(3):
                self.assertEqual(col[w], col[4 + w])
        with self.assertRaisesRegex(native_loft.NativeLoftError, "at least 3"):
            native_loft.closed_skin_control_net(sections[:2], style="Normal")
        with self.assertRaises(native_loft.NativeLoftError):
            native_loft.closed_skin_control_net(sections, style="Developable")

    def test_missing_stale_or_corrupt_native_core_refuses_without_fallback(self):
        secs = [_sec(False), _sec(False), _sec(False)]
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_loft._reset_for_tests()
            with self.assertRaises(native_loft.NativeLoftUnavailable):
                native_loft.plan_loft("Normal", True, None, None, secs)
        native_loft._reset_for_tests()

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_pure_core.dll")}):
            native_loft._reset_for_tests()
            with self.assertRaises(native_loft.NativeLoftUnavailable):
                native_loft.plan_loft("Normal", True, None, None, secs)
        native_loft._reset_for_tests()

        class BadVersion:
            @staticmethod
            def narwhal_pure_core_abi_version():
                return 99

        with patch.object(native_loft.ctypes, "CDLL", return_value=BadVersion()):
            native_loft._reset_for_tests()
            with self.assertRaises(native_loft.NativeLoftUnavailable):
                native_loft.plan_loft("Normal", True, None, None, secs)
        native_loft._reset_for_tests()

        def corrupt_plan(*args):
            # Mutate out_degree_v (index 13) despite returning error -3.
            args[13]._obj.value = 1
            return -3

        with patch.object(native_loft, "_bindings", return_value=(corrupt_plan, lambda *_: -1)):
            with self.assertRaisesRegex(native_loft.NativeLoftUnavailable, "wrote output buffer"):
                native_loft.plan_loft("Normal", True, None, None, secs)


class MockLoftCmdTests(unittest.TestCase):
    """Drive the real ``LoftCmd`` state machine & single-Undo contract on every host."""

    def _load_commands_for_mock(self):
        if HAVE_RHINO3DM:
            _load("narwhal3d.cplane", "narwhal3d/cplane.py")
            bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
            commands = _load("narwhal3d.commands", "narwhal3d/commands.py")
            undo = _load("narwhal3d.undo", "narwhal3d/undo.py")
            return bridge, commands, undo

        # OURS: On Windows hosts without rhino3dm, install a minimal stub only to import
        # `commands.py` so `LoftCmd` option parsing, `Point` step transitions, refusals,
        # and single-step Undo recording are exercised against real `narwhal_pure_core.dll`.
        class _StubMeta(type):
            def __getattr__(cls, name):
                val = _StubMeta(name, (), {})
                setattr(cls, name, val)
                return val

        class _StubModule(types.ModuleType):
            def __getattr__(self, name):
                cls = _StubMeta(name, (), {})
                setattr(self, name, cls)
                return cls

        stub_r3 = _StubModule("rhino3dm")
        stub_r3.Curve = _StubMeta("Curve", (), {})
        stub_r3.Brep = _StubMeta("Brep", (), {})
        stub_r3.Extrusion = _StubMeta("Extrusion", (), {})
        stub_r3.Mesh = _StubMeta("Mesh", (), {})
        stub_r3.NurbsCurve = _StubMeta("NurbsCurve", (), {})
        stub_r3.Surface = _StubMeta("Surface", (), {})
        stub_r3.Point = _StubMeta("Point", (), {})
        stub_r3.Point3d = lambda x=0.0, y=0.0, z=0.0: (float(x), float(y), float(z))
        stub_r3.Vector3d = lambda x=0.0, y=0.0, z=0.0: (float(x), float(y), float(z))
        stub_r3.Plane = _StubMeta("Plane", (), {})
        stub_r3.File3dm = _StubMeta("File3dm", (), {})

        saved = {}
        try:
            saved["rhino3dm"] = sys.modules.get("rhino3dm")
            sys.modules["rhino3dm"] = stub_r3
            _load("narwhal3d.cplane", "narwhal3d/cplane.py")
            bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
            commands = _load("narwhal3d.commands", "narwhal3d/commands.py")
            undo = _load("narwhal3d.undo", "narwhal3d/undo.py")
            return bridge, commands, undo
        finally:
            if saved["rhino3dm"] is None:
                sys.modules.pop("rhino3dm", None)
            else:
                sys.modules["rhino3dm"] = saved["rhino3dm"]

    def test_loft_cmd_closed_point_flows_and_single_undo_step(self):
        bridge, commands, _undo = self._load_commands_for_mock()
        ci_mod = sys.modules["narwhal3d.curve_inputs"]

        if HAVE_RHINO3DM:
            curves = {
                "c1": r3.Circle(r3.Point3d(0, 0, 0), 5.0).ToNurbsCurve(),
                "c2": r3.Circle(r3.Point3d(0, 0, 5), 5.0).ToNurbsCurve(),
                "c3": r3.Circle(r3.Point3d(0, 0, 10), 5.0).ToNurbsCurve(),
                "open1": r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(5, 0, 0)).ToNurbsCurve(),
            }
        else:
            class FakeCurve(ci_mod.r3.Curve):
                IsValid = True

                def __init__(self, closed):
                    self._closed = bool(closed)

                @property
                def IsClosed(self):
                    return self._closed

                def Duplicate(self):
                    return FakeCurve(self._closed)

            curves = {
                "c1": FakeCurve(True),
                "c2": FakeCurve(True),
                "c3": FakeCurve(True),
                "open1": FakeCurve(False),
            }

        class FakeUndo:
            def __init__(self):
                self.records = []
                self._open = None

            recording = property(lambda self: self._open is not None)
            captured = property(lambda self: self.recording and self._open.count > 0)

            def begin(self, name):
                if self._open is None:
                    self._open = types.SimpleNamespace(name=name, count=0, before=None)

            def capture(self, before):
                if self._open is not None:
                    self._open.count += 1
                    self._open.before = before

            def end(self):
                if self._open is not None:
                    if self._open.before is not None:
                        self.records.append((self._open.name, self._open.count))
                    self._open = None

            def abandon(self):
                self._open = None

        class FakeModel:
            def __init__(self):
                self.added = []
                self.revision = 1
                self.observed = self.indexed = True
                self.released = 0

            def object_registry_revision(self):
                return {"revision": self.revision}

            def snapshot(self):
                # As the real registry: a snapshot observes earlier edits and advances.
                if not self.observed:
                    self.observed = True
                    self.revision += 1
                return tuple(self.added)

            def object_id_by_name(self, name):
                # As the real registry: every name lookup re-reads the object index first.
                if not self.indexed:
                    self.indexed = True
                    self.revision += 1
                return name if name in curves else None

            def rollback_scope(self):
                def release():
                    self.released += 1
                return types.SimpleNamespace(release=release)

            def validate_restore(self, baseline):
                assert isinstance(baseline, tuple)

        class FakeCtx:
            def __init__(self, geoms):
                self.geoms = geoms
                self.model = FakeModel()
                self.counters = {}
                self.selection = []
                self.undo = FakeUndo()
                self.fail_after_add = False

            added = property(lambda self: self.model.added)

            def _restore_document(self, baseline, rollback):
                assert rollback is not None
                self.model.added[:] = baseline

            def begin_undo(self, name):
                self.undo.begin(name)

            def end_undo(self):
                self.undo.end()

            def add_geometry(self, geom, base_name):
                self.undo.capture(self.model.snapshot())
                name = f"{base_name}_{len(self.added) + 1}"
                self.added.append((name, geom))
                self.model.revision += 1
                self.counters[base_name] = len(self.added)
                if self.fail_after_add:
                    raise OSError("publication failed")
                return name, name

            def geom_by_name(self, name):
                return self.geoms.get(name)

            def selected_objects(self):
                return [types.SimpleNamespace(name=n) for n in self.selection]

        calls = []

        def fake_loft(secs, style="Straight", closed=False, align=True, *, start_point=None, end_point=None):
            plan = native_loft.plan_loft(
                style,
                bool(closed),
                start_point,
                end_point,
                [_sec(bool(c.IsClosed)) for c in secs],
            )
            calls.append((len(secs), style, closed, start_point, end_point, plan))
            return object()

        with patch.object(bridge, "loft_brep", side_effect=fake_loft), patch.object(
                commands.NarwhalContext, "_same_publication_document",
                staticmethod(lambda a, b: a == b)):
            # 1. Start point -> curve -> end point in ONE undo step.
            ctx = FakeCtx(curves)
            cmd = commands.LoftCmd()
            msg, done = cmd.begin(ctx)
            self.assertFalse(done)
            msg, done = cmd.feed("Point", ctx)
            self.assertFalse(done)
            self.assertIn("Start point", cmd.prompt)
            msg, done = cmd.feed("0,0,-5", ctx)
            self.assertFalse(done)
            self.assertIn("start point set", msg.lower())
            msg, done = cmd.feed("c1", ctx)
            self.assertFalse(done)
            msg, done = cmd.feed("Point", ctx)
            self.assertFalse(done)
            self.assertIn("End point", cmd.prompt)
            msg, done = cmd.feed("0,0,5", ctx)
            self.assertTrue(done)
            self.assertIn("Point", msg)
            self.assertEqual(len(ctx.added), 1)
            self.assertEqual(ctx.undo.records, [("Loft", 1)])
            self.assertEqual(calls[-1][0], 1)
            self.assertEqual(calls[-1][3], (0.0, 0.0, -5.0))
            self.assertEqual(calls[-1][4], (0.0, 0.0, 5.0))

            # Curves no snapshot has observed yet still loft, or refuse, in one step.
            for fault in (None, RuntimeError("owned kernel fault")):
                for selected in ((), ("c1", "c2")):
                    pending = FakeCtx(curves)
                    pending.model.observed = pending.model.indexed = False
                    pending.selection = list(selected)
                    command = commands.LoftCmd()
                    with patch.object(bridge, "loft_brep", side_effect=fault or fake_loft):
                        message, done = command.begin(pending)
                        for line in ("",) if selected else ("c1", "c2", ""):
                            if not done:
                                message, done = command.feed(line, pending)
                    self.assertTrue(done, message)
                    self.assertEqual(message.startswith("Loft failed: owned kernel fault"),
                                     fault is not None, message)
                    self.assertEqual(pending.undo.records, [] if fault else [("Loft", 1)])
                    self.assertEqual(len(pending.added), 0 if fault else 1)

            # 2. Closed=Yes with 3 curves -> succeeds in ONE undo step.
            ctx2 = FakeCtx(curves)
            cmd2 = commands.LoftCmd()
            cmd2.begin(ctx2)
            self.assertEqual(cmd2.feed("Closed=Yes", ctx2)[1], False)
            self.assertTrue(cmd2.opt["Closed"])
            ctx2.selection = ["c1", "c2", "c3"]
            msg, done = cmd2.feed("", ctx2)
            self.assertTrue(done)
            self.assertIn("Closed", msg)
            self.assertEqual(len(ctx2.added), 1)
            self.assertEqual(ctx2.undo.records, [("Loft", 1)])
            self.assertTrue(calls[-1][2])

            # 3. Closed=Yes + Point refused with zero undo records, nothing created, and Point NOT active.
            ctx3 = FakeCtx(curves)
            cmd3 = commands.LoftCmd()
            cmd3.feed("Closed=Yes", ctx3)
            msg, done = cmd3.feed("Point", ctx3)
            self.assertFalse(done)
            self.assertIn("cannot be used together", msg)
            self.assertNotIn("Point", cmd3.active_modes())
            self.assertEqual(ctx3.added, [])
            self.assertEqual(ctx3.undo.records, [])

            # 4. All-point loft with no curves refused.
            ctx4 = FakeCtx(curves)
            cmd4 = commands.LoftCmd()
            cmd4.begin(ctx4)
            cmd4.feed("Point", ctx4)
            cmd4.feed("0,0,0", ctx4)
            msg, done = cmd4.feed("", ctx4)
            self.assertTrue(done)
            self.assertIn("at least one curve", msg.lower())
            self.assertEqual(ctx4.added, [])
            self.assertEqual(ctx4.undo.records, [])

            # 5. Closed=Yes with < 3 curves refused.
            ctx5 = FakeCtx(curves)
            cmd5 = commands.LoftCmd()
            cmd5.begin(ctx5)
            cmd5.feed("Closed=Yes", ctx5)
            ctx5.selection = ["c1", "c2"]
            msg, done = cmd5.feed("", ctx5)
            self.assertTrue(done)
            self.assertIn("at least 3", msg.lower())
            self.assertEqual(ctx5.added, [])

            # 6. End-point only via typed curve -> Point -> coordinates, and Closed=Yes toggled after start point.
            ctx6 = FakeCtx(curves)
            cmd6 = commands.LoftCmd()
            cmd6.begin(ctx6)
            cmd6.feed("c1", ctx6)
            msg, done = cmd6.feed("Point", ctx6)
            self.assertFalse(done)
            self.assertIn("End point", cmd6.prompt)
            msg, done = cmd6.feed("0,0,10", ctx6)
            self.assertTrue(done)
            self.assertIn("Point", msg)
            self.assertEqual(calls[-1][3], None)
            self.assertEqual(calls[-1][4], (0.0, 0.0, 10.0))

            ctx7 = FakeCtx(curves)
            cmd7 = commands.LoftCmd()
            cmd7.begin(ctx7)
            cmd7.feed("Point", ctx7)
            cmd7.feed("0,0,0", ctx7)
            self.assertIn("Point", cmd7.active_modes())
            msg, done = cmd7.feed("Closed=Yes", ctx7)
            self.assertFalse(done)
            self.assertIn("cannot be used together", msg)
            self.assertFalse(cmd7.opt["Closed"])

            # 7. Typed curve pending + selected curve component combined before Point.
            ctx8 = FakeCtx(curves)
            ctx8.selected_subobjects = lambda: [("c2", "Edge", 1)]
            ctx8.clear_subobject_selection = lambda: None
            cmd8 = commands.LoftCmd()
            cmd8.begin(ctx8)
            cmd8.feed("c1", ctx8)
            orig_resolve = ci_mod.resolve

            def resolve_side(c, ref):
                if ref == ("edge", "c2", 1):
                    return curves["c2"]
                return orig_resolve(c, ref)

            with patch.object(ci_mod, "resolve", side_effect=resolve_side):
                msg, done = cmd8.feed("Point", ctx8)
                self.assertFalse(done)
                self.assertIn("End point", cmd8.prompt)
                msg, done = cmd8.feed("0,0,10", ctx8)
            self.assertTrue(done, msg)
            self.assertEqual(len(ctx8.added), 1, msg)
            self.assertEqual(calls[-1][0], 2)

            # 8. Preselected curves run from begin() as one Undo record.
            ctx9 = FakeCtx(curves)
            ctx9.selection = ["c1", "c2"]
            msg, done = commands.LoftCmd().begin(ctx9)
            self.assertEqual((msg, done), ("Created Loft_1 (Normal, 2 curves)", True))
            self.assertEqual(ctx9.undo.records, [("Loft", 1)])
            self.assertEqual(ctx9.model.released, 1)

            # 9. Unknown typed names are refused by name and the prompt stays open (BH-0003).
            ctx10 = FakeCtx(curves)
            cmd10 = commands.LoftCmd()
            cmd10.begin(ctx10)
            for name in ("c1", "Missing"):
                cmd10.feed(name, ctx10)
            before = len(calls)
            self.assertEqual(cmd10.feed("", ctx10), ("Loft: no object named 'Missing'", False))
            for name in ("c2", "c3"):
                cmd10.feed(name, ctx10)
            msg, done = cmd10.feed("", ctx10)
            self.assertTrue(done, msg)
            self.assertEqual(cmd10.args, [["c2", "c3"]])
            self.assertEqual(len(calls), before + 1)

            # 10. A kernel refusal changes nothing and records no Undo step.
            ctx11 = FakeCtx(curves)
            cmd11 = commands.LoftCmd()
            cmd11.begin(ctx11)
            for name in ("c1", "open1"):
                cmd11.feed(name, ctx11)
            msg, done = cmd11.feed("", ctx11)
            self.assertTrue(done)
            self.assertIn("Loft failed: ", msg)
            self.assertEqual((ctx11.added, ctx11.undo.records), ([], []))

            # 11. A publication that dies after adding is rolled back with its counter.
            ctx12 = FakeCtx(curves)
            ctx12.fail_after_add = True
            ctx12.selection = ["c1", "c2"]
            with self.assertRaisesRegex(OSError, "publication failed"):
                commands.LoftCmd().begin(ctx12)
            self.assertEqual((ctx12.added, ctx12.undo.records), ([], []))
            self.assertEqual(ctx12.counters, {})
            self.assertFalse(ctx12.undo.recording)
            self.assertEqual(ctx12.model.released, 1)

            # 12. The effect is claimed, at the current revision, before any geometry is built.
            ctx13 = FakeCtx(curves)
            order = []
            real_claim = commands.native_command.Session.claim

            def claim(session, effect, revision):
                order.append(("claim", revision, len(calls)))
                real_claim(session, effect, revision)
                with self.assertRaises(commands.native_command.CommandError):
                    real_claim(session, effect, revision)     # exactly once

            ctx13.selection = ["c1", "c2"]
            before = len(calls)
            with patch.object(commands.native_command.Session, "claim", claim):
                msg, done = commands.LoftCmd().begin(ctx13)
            self.assertTrue(done, msg)
            self.assertEqual(order, [("claim", 1, before)])
            self.assertEqual(len(ctx13.added), 1)
            self.assertEqual(calls[-1][0], 2)


class BridgeLoftClosedPointWiringTests(unittest.TestCase):
    """Exercise ``bridge.loft_brep`` closed/point control-net assembly & refusals."""

    def test_bridge_loft_brep_closed_and_point_wiring_with_fake_nurbs(self):
        if HAVE_RHINO3DM:
            bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
            c0 = r3.Circle(r3.Point3d(0, 0, 0), 5.0).ToNurbsCurve()
            c1 = r3.Circle(r3.Point3d(0, 0, 5), 3.0).ToNurbsCurve()
            with self.assertRaisesRegex(ValueError, "closed"):
                bridge.loft_brep([c0, c1], style="Normal", closed=True)
            with self.assertRaisesRegex(ValueError, "curve"):
                bridge.loft_brep([], style="Normal", start_point=(0, 0, 0), end_point=(0, 0, 5))
            return

        class _KnotList(list):
            def ToList(self):
                return list(self)

        class _PointGrid(dict):
            def __init__(self, cu, cv):
                super().__init__()
                self.CountU, self.CountV = cu, cv

        class _FakeBrep:
            IsValid = True

            def __init__(self, surf):
                self.surf = surf
                self.Faces = [surf]

        class _FakeSurf:
            IsValid = True

            def __init__(self, dim, rat, ou, ov, cu, cv):
                self.dim, self.rat, self.ou, self.ov, self.cu, self.cv = dim, rat, ou, ov, cu, cv
                self.KnotsU = [0.0] * (cu + ou - 2)
                self.KnotsV = [0.0] * (cv + ov - 2)
                self.Points = _PointGrid(cu, cv)

        class _FakePoint4d:
            def __init__(self, x, y, z, w=1.0):
                self.X, self.Y, self.Z, self.W = x, y, z, w

        class _FakePoint3d:
            def __init__(self, x=0.0, y=0.0, z=0.0):
                self.X, self.Y, self.Z = float(x), float(y), float(z)

        class _FakeInterval:
            def __init__(self, t0, t1):
                self.T0, self.T1 = float(t0), float(t1)

            @property
            def Length(self):
                return self.T1 - self.T0

        class _FakeStubModule(types.ModuleType):
            def __getattr__(self, name):
                cls = type(name, (), {})
                setattr(self, name, cls)
                return cls

        fake_r3 = _FakeStubModule("rhino3dm")
        fake_r3.Curve = type("Curve", (), {})
        fake_r3.Brep = type("Brep", (), {"CreateFromSurface": staticmethod(lambda s: _FakeBrep(s))})
        fake_r3.NurbsSurface = type("NurbsSurface", (), {"Create": staticmethod(_FakeSurf)})
        fake_r3.Point4d = _FakePoint4d
        fake_r3.Point3d = _FakePoint3d
        fake_r3.Interval = _FakeInterval

        class _FakeNurbsCurve(fake_r3.Curve):
            IsValid = True

            def __init__(self, pts, closed=False, rational=False):
                self.Points = [_FakePoint4d(x * w, y * w, z * w, w) for x, y, z, w in pts]
                self.Degree = 1
                self.IsClosed = closed
                self.IsRational = rational
                self.Domain = _FakeInterval(0.0, 1.0)
                self.Knots = _KnotList([0.0] * len(pts))

            def PointAt(self, t):
                p0 = self.Points[0]
                p1 = self.Points[-1]
                w0, w1 = p0.W, p1.W
                return _FakePoint3d(
                    (1 - t) * p0.X / w0 + t * p1.X / w1,
                    (1 - t) * p0.Y / w0 + t * p1.Y / w1,
                    (1 - t) * p0.Z / w0 + t * p1.Z / w1,
                )

            def Duplicate(self):
                return _FakeNurbsCurve(
                    [(p.X / p.W, p.Y / p.W, p.Z / p.W, p.W) for p in self.Points],
                    closed=self.IsClosed,
                    rational=self.IsRational,
                )

            def ToNurbsCurve(self):
                return self

        fake_r3.NurbsCurve = _FakeNurbsCurve

        saved = sys.modules.get("rhino3dm")
        saved_bridge = sys.modules.pop("narwhal3d.bridge", None)
        try:
            sys.modules["rhino3dm"] = fake_r3
            bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")

            segs = [
                _FakeNurbsCurve([(4, 0, 0, 1), (4, 0, 5, 1)]),
                _FakeNurbsCurve([(0, 4, 0, 1), (0, 4, 5, 1)]),
                _FakeNurbsCurve([(-4, 0, 0, 1), (-4, 0, 5, 1)]),
                _FakeNurbsCurve([(0, -4, 0, 1), (0, -4, 5, 1)]),
            ]
            with patch.object(bridge, "record_exact_recipe", return_value=True) as rec:
                b_closed = bridge.loft_brep(segs, style="Normal", closed=True, align=False)
                self.assertEqual(b_closed.surf.cv, 7)
                self.assertEqual(b_closed.surf.ov, 4)
                self.assertEqual(len(b_closed.surf.KnotsV), 9)
                rec.assert_called_once()

                b_loose = bridge.loft_brep(segs, style="Loose", closed=True, align=False)
                self.assertEqual(b_loose.surf.cv, 7)
                self.assertEqual(b_loose.surf.KnotsV, [float(i) for i in range(9)])

                rat = [_FakeNurbsCurve([(5, 0, 0, 1), (5, 5, 0, 0.7071067811865476)], closed=True, rational=True)]
                b_pt = bridge.loft_brep(rat, style="Normal", end_point=(0, 0, 10), align=False)
                self.assertEqual(b_pt.surf.cv, 2)
                apex_w0 = b_pt.surf.Points[0, 1]
                apex_w1 = b_pt.surf.Points[1, 1]
                self.assertAlmostEqual(apex_w0.Z / apex_w0.W, 10.0)
                self.assertAlmostEqual(apex_w1.W, 0.7071067811865476)
                self.assertAlmostEqual(apex_w1.Z / apex_w1.W, 10.0)

                # Multi-wrap closed curve whose 16 uniform samples coincide must still loft,
                # while a genuinely collapsed curve is still refused.
                tri_wrap = _FakeNurbsCurve([(0, 0, 0, 1), (1, 0, 0, 1), (0, 1, 0, 1)], closed=True)
                tri_wrap.PointAt = lambda _t: _FakePoint3d(0.0, 0.0, 0.0)
                b_wrap = bridge.loft_brep([tri_wrap], style="Straight", end_point=(0, 0, 5), align=False)
                self.assertEqual(b_wrap.surf.cv, 2)
                collapsed = _FakeNurbsCurve([(2, 2, 2, 1), (2, 2, 2, 1)], closed=False)
                with self.assertRaisesRegex(ValueError, "loft section 1 is degenerate"):
                    bridge.loft_brep([collapsed], style="Straight", end_point=(0, 0, 5), align=False)
                collapsed_rat = _FakeNurbsCurve([(1, 2, 3, 2), (1, 2, 3, 1)], closed=False)
                with self.assertRaisesRegex(ValueError, "loft section 2 is degenerate"):
                    bridge.loft_brep([tri_wrap, collapsed_rat], style="Straight", align=False)
                bad_dom = _FakeNurbsCurve([(0, 0, 0, 1), (1, 0, 0, 1)], closed=False)
                bad_dom.Domain = _FakeInterval(1.0, 0.0)
                with self.assertRaisesRegex(ValueError, "loft section 2 has an invalid domain"):
                    bridge.loft_brep([tri_wrap, bad_dom], style="Straight", align=False)

                # Non-NURBS curve falls back to 17 samples in bridge.loft_brep -> Rust.
                class _FakeSampleOnlyCurve(fake_r3.Curve):
                    IsValid = True
                    IsClosed = False

                    def __init__(self, p0, p1):
                        self._p0 = p0
                        self._p1 = p1
                        self.Domain = _FakeInterval(0.0, 1.0)

                    def ToNurbsCurve(self):
                        return None

                    def PointAt(self, t):
                        return _FakePoint3d(
                            (1 - t) * self._p0[0] + t * self._p1[0],
                            (1 - t) * self._p0[1] + t * self._p1[1],
                            (1 - t) * self._p0[2] + t * self._p1[2],
                        )

                collapsed_sample = _FakeSampleOnlyCurve((3, 3, 3), (3, 3, 3))
                with self.assertRaisesRegex(ValueError, "loft section 1 is degenerate"):
                    bridge.loft_brep([collapsed_sample], style="Straight", end_point=(0, 0, 5), align=False)

            with self.assertRaisesRegex(ValueError, "closed"):
                bridge.loft_brep(segs[:2], style="Normal", closed=True, align=False)
            with self.assertRaisesRegex(ValueError, "Closed|Point|closed"):
                bridge.loft_brep(segs, style="Normal", closed=True, end_point=(0, 0, 8), align=False)
        finally:
            sys.modules.pop("narwhal3d.bridge", None)
            if saved_bridge is not None:
                sys.modules["narwhal3d.bridge"] = saved_bridge
            if saved is None:
                sys.modules.pop("rhino3dm", None)
            else:
                sys.modules["rhino3dm"] = saved


@unittest.skipUnless(HAVE_RHINO3DM, "requires rhino3dm exact NURBS runtime")
class ExactKernelLoftClosedPointTests(unittest.TestCase):
    def setUp(self):
        self.bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")

    def test_closed_torus_and_point_cone_exact_nurbs_and_occt_recipe(self):
        # 4 upright circles forming a closed torus loop (exact periodic in both U and V).
        rings = []
        for ang in (0.0, 0.5 * math.pi, math.pi, 1.5 * math.pi):
            ring = r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 3.0).ToNurbsCurve()
            ring = self.bridge.transform_geometry(
                ring, r3.Transform.Rotation(0.5 * math.pi, r3.Vector3d(1.0, 0.0, 0.0), r3.Point3d(0.0, 0.0, 0.0))
            )
            ring = self.bridge.transform_geometry(ring, r3.Transform.Translation(10.0, 0.0, 0.0))
            if ang != 0.0:
                ring = self.bridge.transform_geometry(
                    ring, r3.Transform.Rotation(ang, r3.Vector3d(0.0, 0.0, 1.0), r3.Point3d(0.0, 0.0, 0.0))
                )
            rings.append(ring)

        for style in ("Normal", "Tight", "Uniform", "Loose", "Straight"):
            with self.subTest(style=style):
                brep = self.bridge.loft_brep(rings, style=style, closed=True)
                self.assertIsNotNone(brep)
                self.assertEqual(len(brep.Faces), 1)
                srf = brep.Surfaces[0].ToNurbsSurface()
                self.assertTrue(srf.IsClosed(0))
                self.assertTrue(srf.IsClosed(1))
                if style != "Straight":
                    self.assertTrue(srf.IsPeriodic(1))
                if HAVE_OCCT:
                    from narwhal3d import kernel
                    recipe = kernel.recipe_of(brep)
                    master = kernel.master_of(brep)
                    self.assertIsNotNone(recipe)
                    self.assertEqual(recipe["kind"], "brep_data")
                    self.assertIsNotNone(master)
                    self.assertTrue(ob.is_valid(master))
                    self.assertIsNone(kernel.honesty_problem(brep))

        # 1 circle + apex -> exact cone / tapered surface with 1 degenerate edge in OCCT.
        base = r3.Circle(r3.Point3d(0, 0, 0), 5.0).ToNurbsCurve()
        cone = self.bridge.loft_brep([base], style="Straight", end_point=(0, 0, 12))
        self.assertEqual(len(cone.Faces), 1)
        self.assertEqual(len(cone.Edges), 2)
        if HAVE_OCCT:
            from narwhal3d import kernel
            from OCP.BRep import BRep_Tool
            from OCP.TopAbs import TopAbs_EDGE
            from OCP.TopExp import TopExp_Explorer
            from OCP.TopoDS import TopoDS

            master = kernel.master_of(cone)
            self.assertIsNotNone(master)
            self.assertIsNone(kernel.honesty_problem(cone))
            degen = 0
            exp = TopExp_Explorer(master, TopAbs_EDGE)
            while exp.More():
                edge = TopoDS.Edge_s(exp.Current()) if hasattr(TopoDS, "Edge_s") else TopoDS.Edge(exp.Current())
                if BRep_Tool.Degenerated_s(edge):
                    degen += 1
                exp.Next()
            self.assertEqual(degen, 1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
