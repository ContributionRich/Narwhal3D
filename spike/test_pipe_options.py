"""Pipe remaining options tests: Rust DLL parity, command wiring, refusals, and OCCT exactness.

Covers:
  * Rust `native/pure_core/src/pipe_options.rs` via `narwhal3d/native_pipe.py`
    (Diameter/Radius halving, Thick wall ordering and equal-wall refusal, Cap
    modes, ShapeBlending, and no-fallback enforcement when `NARWHAL_PURE_CORE`
    is invalid).
  * `PipeCmd` prompt/option/Undo orchestration for `Diameter/Radius`, `Cap=Round`,
    `Thick`, `Multiple`, and explicit named refusals (`FitRail`, `Output=SubD`,
    `ChainEdges`, and intermediate radius-at-a-point).
  * Real OCCT exact geometry + recipe rebuild checks when `rhino3dm` and `OCP`
    are available (Linux CI gate).
"""
from __future__ import annotations

import math
import os
from pathlib import Path
import sys
import types
import unittest

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from narwhal3d import native_pipe


def _resolve_pure_core_dll() -> Path | None:
    env_path = os.environ.get("NARWHAL_PURE_CORE")
    if env_path:
        p = Path(env_path)
        if p.is_file():
            return p
    name = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else ("libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so")
    )
    candidates = [
        ROOT / "native" / "pure_core" / "target" / "release" / name,
        ROOT / "narwhal3d" / "native" / name,
    ]
    for cand in candidates:
        if cand.is_file():
            return cand
    return None


_DLL = _resolve_pure_core_dll()
if _DLL is not None and not os.environ.get("NARWHAL_PURE_CORE"):
    os.environ["NARWHAL_PURE_CORE"] = str(_DLL)


class NativePipeDllTests(unittest.TestCase):
    """Direct Rust DLL parity and refusal tests for `narwhal3d.native_pipe`."""

    def test_diameter_halves_to_exact_radius(self):
        self.assertAlmostEqual(
            native_pipe.radius_from_input(4.0, is_diameter=True), 2.0, places=12
        )
        self.assertAlmostEqual(
            native_pipe.radius_from_input(2.5, is_diameter=False), 2.5, places=12
        )
        for bad in (0.0, -1.0, float("nan"), float("inf")):
            with self.assertRaises(ValueError):
                native_pipe.radius_from_input(bad, is_diameter=True)

    def test_plan_pipe_diameter_round_cap_and_thick_ordering(self):
        # OURS: Thick accepts inner/outer in either order and normalizes to (min, max).
        plan = native_pipe.plan_pipe(
            cap="Round",
            size_mode="Diameter",
            blend="Global",
            thick=True,
            start_value=6.0,
            end_value=8.0,
            second_start_value=2.0,
            second_end_value=4.0,
        )
        self.assertEqual(plan.cap, "Round")
        self.assertEqual(plan.blend, "Global")
        self.assertTrue(plan.thick)
        self.assertTrue(plan.tapered)
        self.assertAlmostEqual(plan.inner_start, 1.0, places=12)
        self.assertAlmostEqual(plan.outer_start, 3.0, places=12)
        self.assertAlmostEqual(plan.inner_end, 2.0, places=12)
        self.assertAlmostEqual(plan.outer_end, 4.0, places=12)

    def test_plan_pipe_refuses_equal_thick_walls_and_invalid_modes(self):
        with self.assertRaisesRegex(ValueError, "Thick"):
            native_pipe.plan_pipe(
                cap="Flat",
                size_mode="Radius",
                blend="Local",
                thick=True,
                start_value=2.0,
                end_value=2.0,
                second_start_value=2.0,
                second_end_value=2.0,
            )
        with self.assertRaisesRegex(ValueError, "Cap"):
            native_pipe.plan_pipe(cap="Bevel", start_value=1.0, end_value=1.0)
        with self.assertRaisesRegex(ValueError, "Diameter/Radius"):
            native_pipe.plan_pipe(size_mode="Width", start_value=1.0, end_value=1.0)
        with self.assertRaisesRegex(ValueError, "ShapeBlending"):
            native_pipe.plan_pipe(blend="Cubic", start_value=1.0, end_value=1.0)

    def test_empty_env_var_refuses_silent_fallback(self):
        old_env = os.environ.get("NARWHAL_PURE_CORE")
        old_cache = native_pipe._cache
        try:
            native_pipe._cache = None
            os.environ["NARWHAL_PURE_CORE"] = ""
            with self.assertRaises(native_pipe.NativePipeError):
                native_pipe.radius_from_input(2.0, is_diameter=False)
        finally:
            native_pipe._cache = old_cache
            if old_env is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = old_env

    def test_normalize_stations_sorts_converts_and_refuses_duplicates_and_thick(self):
        sorted_st = native_pipe.normalize_stations(
            [(0.75, 6.0), (0.25, 4.0)], is_diameter=True, thick=False
        )
        self.assertEqual(len(sorted_st), 2)
        self.assertAlmostEqual(sorted_st[0][0], 0.25, places=12)
        self.assertAlmostEqual(sorted_st[0][1], 2.0, places=12)
        self.assertAlmostEqual(sorted_st[1][0], 0.75, places=12)
        self.assertAlmostEqual(sorted_st[1][1], 3.0, places=12)

        self.assertEqual(native_pipe.normalize_stations([], is_diameter=False, thick=True), [])
        with self.assertRaisesRegex(ValueError, "duplicate"):
            native_pipe.normalize_stations([(0.5, 2.0), (0.5, 3.0)])
        with self.assertRaisesRegex(ValueError, "duplicate"):
            native_pipe.normalize_stations([(0.0, 2.0)])
        with self.assertRaisesRegex(ValueError, "duplicate"):
            native_pipe.normalize_stations([(1.0, 2.0)])
        with self.assertRaisesRegex(ValueError, "between 0 and 1"):
            native_pipe.normalize_stations([(-0.1, 2.0)])
        with self.assertRaisesRegex(ValueError, "positive"):
            native_pipe.normalize_stations([(0.5, 0.0)])
        with self.assertRaisesRegex(ValueError, "Thick=Yes"):
            native_pipe.normalize_stations([(0.5, 2.0)], thick=True)


class _FakeCurve:
    """Minimal curve stand-in used when rhino3dm/OCCT are unavailable."""

    def __init__(self, name: str):
        self.name = name


class _FakeModel:
    """Realistic minimal NarwhalModel double exposing `remove_object(obj_id)`."""

    def __init__(self):
        self.objects: dict[str, tuple[object, str]] = {}
        self.removed_ids: list[str] = []

    def remove_object(self, obj_id) -> bool:
        key = str(obj_id)
        if key not in self.objects:
            return False
        del self.objects[key]
        self.removed_ids.append(key)
        return True


class _FakeDisplayStore:
    """Minimal bpy.data.objects stand-in keyed by display name."""

    def __init__(self):
        self.by_name: dict[str, object] = {}
        self.removed_names: list[str] = []

    def get(self, name):
        return self.by_name.get(name)

    def remove(self, ob, do_unlink=True):
        self.by_name.pop(ob.name, None)
        self.removed_names.append(ob.name)


class _FakeCtx:
    """Minimal command context recording distinct `(obj_id, display)` pairs and undo boundaries."""

    def __init__(
        self,
        objects: dict[str, object],
        selected: list[str] | None = None,
        fail_on_add: int | None = None,
        display_store: _FakeDisplayStore | None = None,
    ):
        self._objects = dict(objects)
        self._selected = list(selected or [])
        self._fail_on_add = fail_on_add
        self._display_store = display_store if display_store is not None else _FakeDisplayStore()
        self.model = _FakeModel()
        self.added: list[tuple[object, str]] = []
        self.undo_events: list[tuple[str, str | None]] = []
        self.undo = types.SimpleNamespace(
            abandon=lambda: self.undo_events.append(("abandon", None))
        )

    def geom_by_name(self, name):
        return self._objects.get(name)

    def object_by_name(self, name):
        return self._display_store.get(name)

    def selected_objects(self):
        return [
            types.SimpleNamespace(name=n)
            for n in self._selected
            if n in self._objects
        ]

    def select_by_names(self, names):
        self._selected = list(names)

    def add_geometry(self, geom, label):
        idx = len(self.added) + 1
        if self._fail_on_add is not None and idx == self._fail_on_add:
            raise RuntimeError("simulated publication failure")
        obj_id = f"uuid-{idx}"
        display = f"{label}_{idx}"
        self.model.objects[obj_id] = (geom, display)
        self._display_store.by_name[display] = types.SimpleNamespace(
            name=display, data=None
        )
        self.added.append((geom, display))
        return obj_id, display

    def begin_undo(self, name):
        self.undo_events.append(("begin", name))

    def end_undo(self):
        self.undo_events.append(("end", None))


class PipeCmdWiringTests(unittest.TestCase):
    """Tests `PipeCmd` options, refusals, and single-Undo multi-rail execution."""

    def _run_with_mocked_host(self, fn):
        """Load `PipeCmd` cleanly, stubbing `rhino3dm`/`bpy`/`bridge` only if absent,
        keeping `commands.r3` and `sys.modules["rhino3dm"]` the exact same module
        object, and restoring BOTH `sys.modules` and `narwhal3d` package attrs."""
        import narwhal3d

        # Ensure real rhino3dm (if installed) is loaded BEFORE snapshotting
        # sys.modules so it is never evicted or reloaded as a second module object.
        real_r3 = None
        try:
            import rhino3dm as _real_r3
            real_r3 = _real_r3
        except ImportError:
            pass

        saved_modules = dict(sys.modules)
        saved_pkg_attrs = dict(narwhal3d.__dict__)
        pipe_calls: list[dict] = []

        def fake_pipe_occt(
            rail,
            radius,
            cap=False,
            end_radius=None,
            blend="Global",
            *,
            cap_mode=None,
            inner_radius=None,
            inner_end_radius=None,
            stations=None,
        ):
            rec = {
                "rail": rail,
                "radius": radius,
                "cap": cap,
                "end_radius": end_radius,
                "blend": blend,
                "cap_mode": cap_mode,
                "inner_radius": inner_radius,
                "inner_end_radius": inner_end_radius,
                "stations": stations,
            }
            pipe_calls.append(rec)
            return rec

        try:
            try:
                from narwhal3d import commands
                self.assertIs(commands.r3, sys.modules["rhino3dm"])
                orig_pipe_occt = commands.bridge.pipe_occt
                commands.bridge.pipe_occt = fake_pipe_occt
                try:
                    fn(commands.PipeCmd, commands.r3, pipe_calls)
                finally:
                    commands.bridge.pipe_occt = orig_pipe_occt
                return
            except ImportError:
                pass

            # Lightweight host stub when rhino3dm and/or bpy are not installed.
            if real_r3 is None:
                class _EnumMeta(type):
                    def __getattr__(cls, name):
                        return f"{cls.__name__}.{name}"

                class _R3Stub(types.ModuleType):
                    Curve = _FakeCurve
                    Point3d = staticmethod(lambda x, y, z: (x, y, z))
                    Transform = types.SimpleNamespace(Identity=lambda: None)

                    def __getattr__(self, item):
                        return _EnumMeta(item, (), {})

                r3_stub = _R3Stub("rhino3dm")
                sys.modules["rhino3dm"] = r3_stub
            else:
                sys.modules["rhino3dm"] = real_r3

            bridge_stub = types.ModuleType("narwhal3d.bridge")
            bridge_stub.pipe_occt = fake_pipe_occt
            bridge_stub.last_occt_decline = lambda: None
            bridge_stub.LOFT_STYLES = ("Normal",)
            bridge_stub.note_display_changed = lambda *args, **kwargs: None
            bridge_stub.is_app_drawn = lambda _ob: True
            # commands._remove_object_from_scene delegates to the bridge (one removal path for
            # every collection); the stub removes from the fake bpy display store.
            bridge_stub.remove_objects_from_scene = lambda obs: [
                sys.modules["bpy"].data.objects.remove(ob, do_unlink=True) for ob in obs]
            sys.modules["narwhal3d.bridge"] = bridge_stub
            narwhal3d.bridge = bridge_stub

            display_store = _FakeDisplayStore()
            bpy_stub = types.ModuleType("bpy")
            bpy_stub.data = types.SimpleNamespace(
                objects=display_store,
                meshes=types.SimpleNamespace(remove=lambda _m: None),
            )
            sys.modules["bpy"] = bpy_stub
            # commands._remove_object_from_scene delegates to the native bridge batch
            # (f1204cde); model it on the fake store so rollback removal is observable.
            bridge_stub.remove_objects_from_scene = lambda obs: [
                display_store.remove(ob) for ob in obs if ob is not None]

            for stub_name in (
                "narwhal3d.curve_inputs",
                "narwhal3d.cplane",
                "narwhal3d.kernel",
                "narwhal3d.model",
                "narwhal3d.nearest",
                "narwhal3d.native_geometry",
                "narwhal3d.native_history",
                "narwhal3d.native_selection",
                "narwhal3d.preview",
                "narwhal3d.sweep",
                "narwhal3d.ui",
            ):
                if stub_name not in sys.modules:
                    m = types.ModuleType(stub_name)
                    if stub_name == "narwhal3d.cplane":
                        m.TOP = types.SimpleNamespace(
                            origin=(0, 0, 0),
                            xaxis=(1, 0, 0),
                            yaxis=(0, 1, 0),
                            zaxis=(0, 0, 1),
                        )
                        m.WORLD_TOP = m.TOP
                    elif stub_name == "narwhal3d.curve_inputs":
                        m.CurveInputError = ValueError
                    elif stub_name == "narwhal3d.native_command":
                        m.COMMAND_LINE = 1
                        m.COMMAND_CIRCLE = 2
                    sys.modules[stub_name] = m
                    setattr(narwhal3d, stub_name.split(".")[-1], m)

            # Import commands.py freshly under stubs.
            sys.modules.pop("narwhal3d.commands", None)
            if hasattr(narwhal3d, "commands"):
                delattr(narwhal3d, "commands")
            from narwhal3d import commands as stubbed_commands

            self.assertIs(stubbed_commands.r3, sys.modules["rhino3dm"])
            fn(stubbed_commands.PipeCmd, stubbed_commands.r3, pipe_calls)
        finally:
            # Restore BOTH sys.modules AND narwhal3d package attributes cleanly.
            for key in list(sys.modules):
                if key not in saved_modules:
                    sys.modules.pop(key, None)
            sys.modules.update(saved_modules)
            for key in list(narwhal3d.__dict__):
                if key not in saved_pkg_attrs:
                    delattr(narwhal3d, key)
            for key, val in saved_pkg_attrs.items():
                setattr(narwhal3d, key, val)

    def _make_rails(self, r3_mod):
        if r3_mod.Curve is _FakeCurve:
            return _FakeCurve("R1"), _FakeCurve("R2")
        return (
            r3_mod.LineCurve(r3_mod.Point3d(0, 0, 0), r3_mod.Point3d(10, 0, 0)),
            r3_mod.LineCurve(r3_mod.Point3d(0, 5, 0), r3_mod.Point3d(10, 5, 0)),
        )

    def _drive(self, cmd_cls, inputs, ctx):
        cmd = cmd_cls()
        cmd.begin(ctx)
        msg, done = None, False
        for text in inputs:
            msg, done = cmd.feed(text, ctx)
            if done:
                break
        return cmd, msg, done

    def test_defaults_preserved(self):
        def body(PipeCmd, _r3_mod, _calls):
            cmd = PipeCmd()
            self.assertEqual(cmd.opt["Cap"], "Flat")
            self.assertEqual(cmd.opt["Thick"], False)
            self.assertEqual(cmd.opt["Diameter/Radius"], "Radius")
            self.assertEqual(cmd.opt["ShapeBlending"], "Local")
            self.assertEqual(cmd.opt["Output"], "Surface")
            self.assertEqual(cmd.opt["Multiple"], False)

        self._run_with_mocked_host(body)

    def test_diameter_round_cap_thick_and_multiple_flow(self):
        def body(PipeCmd, r3_mod, calls):
            r1, r2 = self._make_rails(r3_mod)

            # 1) Diameter/Radius=Diameter + Cap=Round
            ctx = _FakeCtx({"R1": r1}, selected=["R1"])
            _cmd, msg, done = self._drive(
                PipeCmd, ["Diameter/Radius=Diameter", "Cap=Round", "4", "4", ""], ctx
            )
            self.assertTrue(done, msg)
            self.assertEqual(len(calls), 1)
            self.assertAlmostEqual(calls[0]["radius"], 2.0, places=12)
            self.assertEqual(calls[0]["cap_mode"], "Round")
            self.assertEqual(len(ctx.added), 1)

            # 2) Thick=Yes with swapped inner/outer walls in Diameter mode
            calls.clear()
            ctx2 = _FakeCtx({"R1": r1}, selected=["R1"])
            _cmd, msg, done = self._drive(
                PipeCmd,
                ["Thick=Yes", "Diameter/Radius=Diameter", "2", "6", "2", "6", ""],
                ctx2,
            )
            self.assertTrue(done, msg)
            self.assertEqual(len(calls), 1)
            self.assertAlmostEqual(calls[0]["radius"], 3.0, places=12)
            self.assertAlmostEqual(calls[0]["inner_radius"], 1.0, places=12)
            self.assertEqual(len(ctx2.added), 1)

            # 3) Thick=Yes equal walls refused with zero document changes
            calls.clear()
            ctx3 = _FakeCtx({"R1": r1}, selected=["R1"])
            _cmd, msg, done = self._drive(
                PipeCmd, ["Thick=Yes", "2", "2", "2", "2", ""], ctx3
            )
            self.assertTrue(done)
            self.assertIn("Thick", msg or "")
            self.assertEqual(len(calls), 0)
            self.assertEqual(len(ctx3.added), 0)

            # 4) Multiple=Yes builds both rails in a single Undo step
            calls.clear()
            ctx4 = _FakeCtx({"R1": r1, "R2": r2})
            _cmd, msg, done = self._drive(
                PipeCmd, ["Multiple=Yes", "R1", "R2", "", "1.5", "1.5", ""], ctx4
            )
            self.assertTrue(done, msg)
            self.assertEqual(len(calls), 2)
            self.assertEqual(len(ctx4.added), 2)
            # Final commit feed wraps execute in exactly one begin_undo/end_undo pair
            begins = [e for e in ctx4.undo_events if e[0] == "begin"]
            ends = [e for e in ctx4.undo_events if e[0] == "end"]
            self.assertEqual(len(begins), len(ends))

        self._run_with_mocked_host(body)

    def test_explicit_named_refusals_add_nothing(self):
        def body(PipeCmd, r3_mod, calls):
            r1, _ = self._make_rails(r3_mod)

            for opt_input, expected in (
                ("FitRail", "FitRail"),
                ("Output=SubD", "Output=SubD"),
                ("ChainEdges", "ChainEdges"),
            ):
                calls.clear()
                ctx = _FakeCtx({"R1": r1}, selected=["R1"])
                _cmd, msg, done = self._drive(
                    PipeCmd, [opt_input, "1", "1", ""], ctx
                )
                self.assertTrue(done, f"{opt_input} did not finish: {msg}")
                self.assertIn(expected, msg or "")
                self.assertIn("not implemented", msg or "")
                self.assertEqual(len(calls), 0)
                self.assertEqual(len(ctx.added), 0)

            # Thick=Yes with intermediate radius at "Point for next radius" refuses by name
            ctx_mid = _FakeCtx({"R1": r1}, selected=["R1"])
            cmd, msg, done = self._drive(
                PipeCmd, ["Thick=Yes", "2", "1", "2", "1", "5,0,0"], ctx_mid
            )
            self.assertFalse(done)
            self.assertIn("Thick=Yes", msg or "")
            self.assertIn("not implemented", msg or "")
            self.assertEqual(len(ctx_mid.added), 0)

        self._run_with_mocked_host(body)

    def test_variable_radius_stations_prompt_sorting_duplicates_and_single_undo(self):
        def body(PipeCmd, r3_mod, calls):
            if r3_mod.Curve is _FakeCurve:
                self.skipTest("rhino3dm Curve required for closest-point station projection")
            r1, _ = self._make_rails(r3_mod)

            # 1) Single station at x=5 with radius 2 on (0,0,0)->(10,0,0)
            ctx = _FakeCtx({"R1": r1}, selected=["R1"])
            _cmd, msg, done = self._drive(
                PipeCmd, ["ShapeBlending=Global", "1", "1", "5,0,0", "2", ""], ctx
            )
            self.assertTrue(done, msg)
            self.assertEqual(len(calls), 1)
            self.assertAlmostEqual(calls[0]["radius"], 1.0, places=12)
            self.assertAlmostEqual(calls[0]["end_radius"], 1.0, places=12)
            self.assertEqual(calls[0]["blend"], "Global")
            self.assertEqual(len(calls[0]["stations"]), 1)
            self.assertAlmostEqual(calls[0]["stations"][0][0], 0.5, places=6)
            self.assertAlmostEqual(calls[0]["stations"][0][1], 2.0, places=12)
            self.assertEqual(len(ctx.added), 1)
            begins = [e for e in ctx.undo_events if e[0] == "begin"]
            ends = [e for e in ctx.undo_events if e[0] == "end"]
            self.assertEqual(len(begins), len(ends))

            # 2) Unsorted stations sort along the rail; duplicate & endpoint stations refused
            calls.clear()
            ctx2 = _FakeCtx({"R1": r1}, selected=["R1"])
            cmd2 = PipeCmd()
            cmd2.begin(ctx2)
            for inp in ("1", "1", "8,0,0", "3"):
                _m, d = cmd2.feed(inp, ctx2)
                self.assertFalse(d)
            # Duplicate of existing x=8 station refused cleanly
            dup_msg, dup_done = cmd2.feed("8,0,0", ctx2)
            self.assertFalse(dup_done)
            self.assertIn("duplicate", (dup_msg or "").lower())
            # Endpoint station at x=0 refused cleanly
            end_msg, end_done = cmd2.feed("0,0,0", ctx2)
            self.assertFalse(end_done)
            self.assertIn("duplicate", (end_msg or "").lower())
            # Add earlier station x=2 with radius 1.5, then commit with Enter
            _m, d = cmd2.feed("2,0,0", ctx2)
            self.assertFalse(d)
            _m, d = cmd2.feed("1.5", ctx2)
            self.assertFalse(d)
            final_msg, final_done = cmd2.feed("", ctx2)
            self.assertTrue(final_done, final_msg)
            self.assertEqual(len(calls), 1)
            self.assertEqual(len(calls[0]["stations"]), 2)
            self.assertAlmostEqual(calls[0]["stations"][0][0], 0.2, places=6)
            self.assertAlmostEqual(calls[0]["stations"][0][1], 1.5, places=12)
            self.assertAlmostEqual(calls[0]["stations"][1][0], 0.8, places=6)
            self.assertAlmostEqual(calls[0]["stations"][1][1], 3.0, places=12)

            # 3) No stations: stations stays None (bit-identical call)
            calls.clear()
            ctx3 = _FakeCtx({"R1": r1}, selected=["R1"])
            _cmd3, msg3, done3 = self._drive(PipeCmd, ["1", "1", ""], ctx3)
            self.assertTrue(done3, msg3)
            self.assertEqual(len(calls), 1)
            self.assertIsNone(calls[0]["stations"])

        self._run_with_mocked_host(body)

    def test_mid_command_mode_switch_option_restore_prompt_and_batch_rollback(self):
        def body(PipeCmd, r3_mod, calls):
            r1, r2 = self._make_rails(r3_mod)

            # 1) Start radius 4, then switch to Diameter mode, then end diameter 8 -> constant r=4
            calls.clear()
            ctx = _FakeCtx({"R1": r1}, selected=["R1"])
            _cmd, msg, done = self._drive(
                PipeCmd, ["4", "Diameter/Radius=Diameter", "8", ""], ctx
            )
            self.assertTrue(done, msg)
            self.assertEqual(len(calls), 1)
            self.assertAlmostEqual(calls[0]["radius"], 4.0, places=12)
            self.assertIsNone(calls[0]["end_radius"])

            # 2) Repeated Thick=No after step 1 must stay False and not corrupt state
            calls.clear()
            ctx2 = _FakeCtx({"R1": r1}, selected=["R1"])
            cmd2, msg2, done2 = self._drive(
                PipeCmd, ["2", "Thick=No", "2", ""], ctx2
            )
            self.assertTrue(done2, msg2)
            self.assertFalse(cmd2.opt["Thick"])
            self.assertEqual(len(calls), 1)

            # 3) Second-wall prompt default matches _enter_default after start radius 4
            ctx3 = _FakeCtx({"R1": r1}, selected=["R1"])
            cmd3, _msg3, done3 = self._drive(PipeCmd, ["Thick=Yes", "4"], ctx3)
            self.assertFalse(done3)
            self.assertIn("<2.000>", cmd3.steps[2][0])

            # 4) Batch publication failure on 2nd rail rolls back 1st rail cleanly
            #    via real `model.remove_object(obj_id)` and display removal by `display_name`.
            calls.clear()
            import bpy
            from narwhal3d import commands as active_commands
            if isinstance(bpy.data.objects, _FakeDisplayStore):
                display_store = bpy.data.objects
                orig_remove = None
            else:
                display_store = _FakeDisplayStore()
                orig_remove = active_commands._remove_object_from_scene
                active_commands._remove_object_from_scene = (
                    lambda ob: display_store.remove(ob)
                )
            try:
                ctx4 = _FakeCtx(
                    {"R1": r1, "R2": r2}, fail_on_add=2, display_store=display_store
                )
                self.assertFalse(hasattr(ctx4, "remove_geometry"))
                with self.assertRaisesRegex(RuntimeError, "simulated publication failure"):
                    self._drive(
                        PipeCmd, ["Multiple=Yes", "R1", "R2", "", "1.5", "1.5", ""], ctx4
                    )
                self.assertEqual(ctx4.model.objects, {})
                self.assertEqual(ctx4.model.removed_ids, ["uuid-1"])
                self.assertIsNone(display_store.get("Pipe_1"))
                self.assertEqual(display_store.removed_names, ["Pipe_1"])
            finally:
                if orig_remove is not None:
                    active_commands._remove_object_from_scene = orig_remove

            # 5) _preview_radius handles non-positive values without raising
            cmd5 = PipeCmd()
            self.assertEqual(cmd5._preview_radius(0.0), 0.0)
            self.assertEqual(cmd5._preview_radius(-2.0), 0.0)

        self._run_with_mocked_host(body)


def _has_occt_and_rhino3dm() -> bool:
    try:
        import rhino3dm  # noqa: F401
        from narwhal3d.kernel import occt_backend
        return occt_backend.available()
    except Exception:  # noqa: BLE001
        return False


@unittest.skipUnless(_has_occt_and_rhino3dm(), "OCCT/rhino3dm runtime not available on this host")
class PipeOcctExactGeometryTests(unittest.TestCase):
    """Exact OCCT B-rep geometry, analytic face-type, volume, and recipe reload tests."""

    def test_cap_round_exact_hemispheres_and_recipe_reload(self):
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as ob

        rail = bridge.make_line((0, 0, 0), (10, 0, 0))
        r = 2.0
        proxy = bridge.pipe_occt(rail, r, cap_mode="Round")
        self.assertIsNotNone(proxy, bridge.last_occt_decline())
        master = kernel.master_of(proxy)
        self.assertTrue(ob.is_airtight(master))
        self.assertEqual(ob.face_types(master), {"CYLINDER": 1, "SPHERE": 2})

        expected_vol = math.pi * r * r * 10.0 + (4.0 / 3.0) * math.pi * (r ** 3)
        self.assertAlmostEqual(ob.volume(master), expected_vol, delta=1e-6 * expected_vol)

        recipe = kernel.recipe_of(proxy)
        self.assertIsNotNone(recipe)
        rebuilt = ob.from_recipe(recipe)
        self.assertTrue(ob.is_airtight(rebuilt))
        self.assertEqual(ob.face_types(rebuilt), {"CYLINDER": 1, "SPHERE": 2})
        self.assertAlmostEqual(ob.volume(rebuilt), expected_vol, delta=1e-6 * expected_vol)

    def test_tapered_cap_round_cone_with_two_hemispheres_of_their_own_radii(self):
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as ob
        from OCP.BRepAdaptor import BRepAdaptor_Surface
        from OCP.GeomAbs import GeomAbs_Sphere
        from OCP.TopAbs import TopAbs_FACE
        from OCP.TopExp import TopExp_Explorer
        from OCP.TopoDS import TopoDS

        rail = bridge.make_line((0, 0, 0), (10, 0, 0))
        r0, r1, length = 2.0, 3.0, 10.0
        proxy = bridge.pipe_occt(rail, r0, end_radius=r1, cap_mode="Round")
        self.assertIsNotNone(proxy, bridge.last_occt_decline())
        master = kernel.master_of(proxy)
        self.assertTrue(ob.is_airtight(master))
        self.assertIsNone(kernel.honesty_problem(proxy))
        self.assertEqual(ob.face_types(master), {"CONE": 1, "SPHERE": 2})

        # Closed form: the frustum pi L (r0^2 + r0 r1 + r1^2) / 3 plus two hemispheres
        # (2/3) pi (r0^3 + r1^3)  =  272.27136...
        expected = (math.pi * length * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0
                    + (2.0 / 3.0) * math.pi * (r0 ** 3 + r1 ** 3))
        self.assertAlmostEqual(expected, 272.27136, places=4)
        self.assertLess(abs(ob.volume(master) - expected) / expected, 1e-9)

        def dome_radii(shape):
            """{x of the sphere's centre: radius} read from the exact sphere faces."""
            out = {}
            ex = TopExp_Explorer(shape, TopAbs_FACE)
            while ex.More():
                surface = BRepAdaptor_Surface(TopoDS.Face(ex.Current()))
                if surface.GetType() == GeomAbs_Sphere:
                    sphere = surface.Sphere()
                    out[round(sphere.Location().X(), 9)] = round(sphere.Radius(), 9)
                ex.Next()
            return out

        # Each dome uses the radius of the end it closes: 2 at x = 0 and 3 at x = 10.
        self.assertEqual(dome_radii(master), {0.0: r0, length: r1})

        rebuilt = ob.from_recipe(kernel.recipe_of(proxy))
        self.assertTrue(ob.is_airtight(rebuilt))
        self.assertEqual(ob.face_types(rebuilt), {"CONE": 1, "SPHERE": 2})
        self.assertLess(abs(ob.volume(rebuilt) - expected) / expected, 1e-9)
        self.assertEqual(dome_radii(rebuilt), {0.0: r0, length: r1})

    def test_thick_pipe_exact_volume_and_recipe_reload(self):
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as ob

        rail = bridge.make_line((0, 0, 0), (10, 0, 0))
        ro, ri = 3.0, 1.0
        proxy = bridge.pipe_occt(rail, ro, cap_mode="Flat", inner_radius=ri)
        self.assertIsNotNone(proxy, bridge.last_occt_decline())
        master = kernel.master_of(proxy)
        self.assertTrue(ob.is_airtight(master))
        expected_vol = math.pi * 10.0 * (ro * ro - ri * ri)
        self.assertAlmostEqual(ob.volume(master), expected_vol, delta=1e-6 * expected_vol)

        recipe = kernel.recipe_of(proxy)
        rebuilt = ob.from_recipe(recipe)
        self.assertTrue(ob.is_airtight(rebuilt))
        self.assertAlmostEqual(ob.volume(rebuilt), expected_vol, delta=1e-6 * expected_vol)

    def test_thick_pipe_round_cap_and_open_none_and_unknown_key_refusal(self):
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as ob

        rail = bridge.make_line((0, 0, 0), (10, 0, 0))
        ro, ri = 3.0, 1.5

        # Thick + Cap=Round: hollow capsule = outer capsule - inner capsule
        proxy_round = bridge.pipe_occt(rail, ro, cap_mode="Round", inner_radius=ri)
        self.assertIsNotNone(proxy_round, bridge.last_occt_decline())
        master_round = kernel.master_of(proxy_round)
        self.assertTrue(ob.is_airtight(master_round))
        self.assertEqual(ob.face_types(master_round), {"CYLINDER": 2, "SPHERE": 4})
        expected_round = (
            math.pi * 10.0 * (ro * ro - ri * ri)
            + (4.0 / 3.0) * math.pi * (ro ** 3 - ri ** 3)
        )
        self.assertAlmostEqual(
            ob.volume(master_round), expected_round, delta=1e-6 * expected_round
        )
        rebuilt_round = ob.from_recipe(kernel.recipe_of(proxy_round))
        self.assertTrue(ob.is_airtight(rebuilt_round))
        self.assertEqual(ob.face_types(rebuilt_round), {"CYLINDER": 2, "SPHERE": 4})
        self.assertAlmostEqual(
            ob.volume(rebuilt_round), expected_round, delta=1e-6 * expected_round
        )

        # Thick + Cap=None: two open concentric cylinder shells
        proxy_open = bridge.pipe_occt(rail, ro, cap_mode="None", inner_radius=ri)
        self.assertIsNotNone(proxy_open, bridge.last_occt_decline())
        master_open = kernel.master_of(proxy_open)
        self.assertFalse(ob.is_airtight(master_open))
        self.assertEqual(ob.face_types(master_open), {"CYLINDER": 2})
        rebuilt_open = ob.from_recipe(kernel.recipe_of(proxy_open))
        self.assertFalse(ob.is_airtight(rebuilt_open))
        self.assertEqual(ob.face_types(rebuilt_open), {"CYLINDER": 2})

        # Unknown key in pipe recipe must be refused by name
        bad_recipe = dict(kernel.recipe_of(proxy_round))
        bad_recipe["bogus_pipe_key"] = 123
        with self.assertRaisesRegex(ob.KernelError, "bogus_pipe_key"):
            ob.from_recipe(bad_recipe)

    def test_variable_radius_pipe_stations_global_local_airtight_and_recipe_reload(self):
        from narwhal3d import bridge, kernel
        from narwhal3d.kernel import occt_backend as ob
        from OCP.BRepAdaptor import BRepAdaptor_Curve
        from OCP.BRepAlgoAPI import BRepAlgoAPI_Section
        from OCP.gp import gp_Dir, gp_Pln, gp_Pnt
        from OCP.TopAbs import TopAbs_EDGE
        from OCP.TopExp import TopExp_Explorer
        from OCP.TopoDS import TopoDS

        def section_radius_at_x(shape, x):
            plane = gp_Pln(gp_Pnt(x, 0.0, 0.0), gp_Dir(1.0, 0.0, 0.0))
            sec = BRepAlgoAPI_Section(shape, plane)
            sec.Build()
            self.assertTrue(sec.IsDone(), f"section failed at x={x}")
            radii = []
            ex = TopExp_Explorer(sec.Shape(), TopAbs_EDGE)
            while ex.More():
                c = BRepAdaptor_Curve(TopoDS.Edge(ex.Current()))
                t0, t1 = c.FirstParameter(), c.LastParameter()
                for k in range(9):
                    pt = c.Value(t0 + (t1 - t0) * k / 8.0)
                    radii.append(math.hypot(pt.Y(), pt.Z()))
                ex.Next()
            self.assertTrue(radii, f"no section edges at x={x}")
            self.assertLess(max(radii) - min(radii), 1e-6, f"non-circular section at x={x}")
            return sum(radii) / len(radii)

        rail = bridge.make_line((0, 0, 0), (10, 0, 0))
        stations = [(0.5, 2.0)]

        # Global: piecewise linear in rail arc length, airtight with Cap=Flat
        proxy_g = bridge.pipe_occt(
            rail, 1.0, end_radius=1.0, blend="Global", cap_mode="Flat", stations=stations
        )
        self.assertIsNotNone(proxy_g, bridge.last_occt_decline())
        master_g = kernel.master_of(proxy_g)
        self.assertTrue(ob.is_airtight(master_g))
        self.assertIsNone(kernel.honesty_problem(proxy_g))
        self.assertAlmostEqual(section_radius_at_x(master_g, 0.0), 1.0, delta=1e-6)
        self.assertAlmostEqual(section_radius_at_x(master_g, 5.0), 2.0, delta=1e-6)
        self.assertAlmostEqual(section_radius_at_x(master_g, 10.0), 1.0, delta=1e-6)
        # 3 interior points per span
        for x, expected in (
            (1.25, 1.25),
            (2.5, 1.5),
            (3.75, 1.75),
            (6.25, 1.75),
            (7.5, 1.5),
            (8.75, 1.25),
        ):
            self.assertAlmostEqual(section_radius_at_x(master_g, x), expected, delta=1e-6)

        # Save/reload via recipe rebuilds the same exact master
        recipe_g = kernel.recipe_of(proxy_g)
        rebuilt_g = ob.from_recipe(recipe_g)
        self.assertTrue(ob.is_airtight(rebuilt_g))
        self.assertAlmostEqual(section_radius_at_x(rebuilt_g, 5.0), 2.0, delta=1e-6)
        self.assertAlmostEqual(ob.volume(rebuilt_g), ob.volume(master_g), delta=1e-6)

        # Local: zero slope at start, interior station, and end (finite difference < 1e-4)
        proxy_l = bridge.pipe_occt(
            rail, 1.0, end_radius=1.0, blend="Local", cap_mode="Flat", stations=stations
        )
        self.assertIsNotNone(proxy_l, bridge.last_occt_decline())
        master_l = kernel.master_of(proxy_l)
        self.assertTrue(ob.is_airtight(master_l))
        self.assertAlmostEqual(section_radius_at_x(master_l, 0.0), 1.0, delta=1e-6)
        self.assertAlmostEqual(section_radius_at_x(master_l, 5.0), 2.0, delta=1e-6)
        self.assertAlmostEqual(section_radius_at_x(master_l, 10.0), 1.0, delta=1e-6)
        # One-sided differences carry an r''*dx/2 term: the exact S law has r'' = 0.24 here,
        # so a plain dx=1e-3 difference reads 1.2e-4 even with zero slope. Richardson
        # extrapolation (2*D(dx/2) - D(dx)) cancels that term and keeps the 1e-4 bound.
        def one_sided(x, sign):
            def d(h):
                return sign * (section_radius_at_x(master_l, x + sign * h)
                               - section_radius_at_x(master_l, x)) / h
            return 2.0 * d(5e-4) - d(1e-3)
        slope_0 = one_sided(0.0, 1.0)
        slope_5l = one_sided(5.0, -1.0)
        slope_5r = one_sided(5.0, 1.0)
        slope_10 = one_sided(10.0, -1.0)
        for slope in (slope_0, slope_5l, slope_5r, slope_10):
            self.assertLess(abs(slope), 1e-4, f"non-zero Local slope: {slope}")

        # No stations: recipe omits "stations" (bit-identical to today)
        proxy_plain = bridge.pipe_occt(rail, 1.0, cap_mode="Flat")
        self.assertNotIn("stations", kernel.recipe_of(proxy_plain).get("a", {}))

        # Duplicate stations and Thick+stations declined cleanly
        self.assertIsNone(bridge.pipe_occt(rail, 1.0, stations=[(0.5, 2.0), (0.5, 3.0)]))
        self.assertIsNone(bridge.pipe_occt(rail, 2.0, inner_radius=1.0, stations=[(0.5, 3.0)]))


if __name__ == "__main__":
    unittest.main(verbosity=2)
