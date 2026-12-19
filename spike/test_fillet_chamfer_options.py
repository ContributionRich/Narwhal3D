"""Tests for FilletEdge and ChamferEdge options backed by narwhal_pure_core.

Covers:
1. Direct Rust C ABI and ``narwhal3d.native_bevel_options`` parity, refusal,
   short-buffer, and error contracts for ``ChainEdges``, ``FaceEdges``,
   ``PreviousEdgeSelection``, ``Edit``, and ``TrimAndJoin``.
2. Isolated command-wiring tests for ``FilletEdgeCmd`` and ``ChamferEdgeCmd``
   exercising ``FaceEdges``, ``PreviousEdgeSelection``, ``Edit``, ``TrimAndJoin``,
   and explicit ``History`` refusal (compatible with or without ``rhino3dm``/OCCT).
"""
from __future__ import annotations

import ast
import ctypes
import importlib.util
import math
import os
from pathlib import Path
import sys
import types
import unittest
import unittest.mock
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
if "narwhal3d" not in sys.modules:
    _pkg = types.ModuleType("narwhal3d")
    _pkg.__path__ = [str(ROOT / "narwhal3d")]
    _pkg.__package__ = "narwhal3d"
    sys.modules["narwhal3d"] = _pkg

from narwhal3d import native_bevel_options  # noqa: E402

try:
    import rhino3dm as _r3  # noqa: F401
    _HAVE_RHINO3DM = True
except ImportError:
    _HAVE_RHINO3DM = False


class BevelOptionsNativeTests(unittest.TestCase):
    def setUp(self):
        native_bevel_options._reset_for_tests()

    def test_edge_chain_loop_direction_branch_gap_and_curvature_refusal(self):
        loop = [
            {"edge_id": 1, "flags": 0, "v0": 10, "v1": 20,
             "p0": (0, 0, 0), "p1": (1, 0, 0), "t0": (1, 0, 0), "t1": (1, 0, 0)},
            {"edge_id": 2, "flags": 0, "v0": 20, "v1": 30,
             "p0": (1, 0, 0), "p1": (2, 1, 0), "t0": (1, 0, 0), "t1": (0, 1, 0)},
            {"edge_id": 3, "flags": 0, "v0": 30, "v1": 40,
             "p0": (2, 1, 0), "p1": (1, 2, 0), "t0": (0, 1, 0), "t1": (-1, 0, 0)},
            {"edge_id": 4, "flags": 0, "v0": 40, "v1": 10,
             "p0": (1, 2, 0), "p1": (0, 0, 0), "t0": (-1, 0, 0), "t1": (1, 0, 0)},
        ]
        before = native_bevel_options._native_calls
        edges, branches = native_bevel_options.plan_edge_chain(
            loop, 1, continuity="Tangency", angle_tolerance_deg=1.0,
            gap_tolerance=0.0, direction="Both",
        )
        self.assertEqual(native_bevel_options._native_calls, before + 1)
        self.assertEqual(edges, [1, 2, 3, 4])
        self.assertEqual(branches, [])

        fwd, _ = native_bevel_options.plan_edge_chain(loop, 1, direction="Forward")
        back, _ = native_bevel_options.plan_edge_chain(loop, 1, direction="Backward")
        self.assertEqual(fwd, [1, 2, 3, 4])
        self.assertEqual(back, [2, 3, 4, 1])

        # Branch stop reports junction point
        branched = [
            {"edge_id": 1, "v0": 10, "v1": 20,
             "p0": (0, 0, 0), "p1": (1, 0, 0), "t0": (1, 0, 0), "t1": (1, 0, 0)},
            {"edge_id": 2, "v0": 20, "v1": 30,
             "p0": (1, 0, 0), "p1": (2, 0, 0), "t0": (1, 0, 0), "t1": (1, 0, 0)},
            {"edge_id": 3, "v0": 20, "v1": 40,
             "p0": (1, 0, 0), "p1": (2, 0, 0), "t0": (1, 0, 0), "t1": (1, 0, 0)},
        ]
        b_edges, b_pts = native_bevel_options.plan_edge_chain(branched, 1)
        self.assertEqual(b_edges, [1])
        self.assertEqual(b_pts, [(1.0, 0.0, 0.0)])

        # Gap bridging
        gapped = [
            {"edge_id": 1, "v0": 10, "v1": 20,
             "p0": (0, 0, 0), "p1": (10, 0, 0), "t0": (1, 0, 0), "t1": (1, 0, 0)},
            {"edge_id": 2, "v0": 30, "v1": 40,
             "p0": (10.004, 0, 0), "p1": (20, 0, 0), "t0": (1, 0, 0), "t1": (1, 0, 0)},
        ]
        self.assertEqual(native_bevel_options.plan_edge_chain(gapped, 1, gap_tolerance=0.0)[0], [1])
        self.assertEqual(native_bevel_options.plan_edge_chain(gapped, 1, gap_tolerance=0.005)[0], [1, 2])

        # Asymmetric non-axis-aligned tangent boundary (17 deg vs 20.5 deg -> 3.5 deg)
        # with edge 2 stored in reversed orientation (sharing v1=20, tangent = -t2).
        a1, a2 = math.radians(17.0), math.radians(20.5)
        t1 = (math.cos(a1), math.sin(a1), 0.0)
        t2 = (math.cos(a2), math.sin(a2), 0.0)
        p_mid = (3.7 * t1[0], 3.7 * t1[1], 1.25)
        p_far = (p_mid[0] + 2.9 * t2[0], p_mid[1] + 2.9 * t2[1], 1.25)
        tilted = [
            {"edge_id": 1, "v0": 10, "v1": 20, "p0": (0.0, 0.0, 1.25), "p1": p_mid, "t0": t1, "t1": t1},
            {"edge_id": 2, "v0": 30, "v1": 20, "p0": p_far, "p1": p_mid,
             "t0": (-t2[0], -t2[1], 0.0), "t1": (-t2[0], -t2[1], 0.0)},
        ]
        self.assertEqual(
            native_bevel_options.plan_edge_chain(tilted, 1, angle_tolerance_deg=3.0, direction="Forward")[0],
            [1],
        )
        self.assertEqual(
            native_bevel_options.plan_edge_chain(tilted, 1, angle_tolerance_deg=4.0, direction="Forward")[0],
            [1, 2],
        )

        # Curvature explicitly refused
        with self.assertRaises(ValueError) as cm:
            native_bevel_options.plan_edge_chain(gapped, 1, continuity="Curvature")
        self.assertIn("Curvature is not implemented yet", str(cm.exception))

    def test_face_edges_and_previous_selection_planning(self):
        res = native_bevel_options.plan_face_edges(
            [8, 3, 5, 3, 7],
            [0, 0, native_bevel_options.EDGE_FLAG_SEAM_OR_DEGENERATE, 0, 0],
            [1, 2, 3, 4, 5, 6, 7, 8],
            [7, 1],
        )
        self.assertEqual(res, {"merged": (7, 1, 3, 8), "added": 2, "skipped_seam": 1})

        prev = native_bevel_options.plan_previous_selection(
            [4, 2, 99, 2, 1], [1, 2, 3, 4], [2]
        )
        self.assertEqual(prev, {"merged": (2, 4, 1), "restored": 3, "added": 2, "missing": 1})

    def test_edit_recipe_validation_and_trim_plan(self):
        base = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}
        valid_fillet = {
            "kind": "fillet",
            "size": 0.5,
            "a": base,
            "edges": [1, 2],
            "edge_targets": [{"id": 1}, {"id": 2}],
            "edge_radii": [[0.5, 0.75], [0.5, 0.5]],
            "edge_endpoints": [[[0, 0, 0], [10, 0, 0]], [[10, 0, 0], [10, 10, 0]]],
        }
        self.assertIsNone(native_bevel_options.validate_edit_recipe("fillet", valid_fillet))
        self.assertIn("not a matching chamfer",
                      native_bevel_options.validate_edit_recipe("chamfer", valid_fillet))
        self.assertIn("transformed",
                      native_bevel_options.validate_edit_recipe("fillet", {**valid_fillet, "xform": [1]}))
        self.assertIn("untrimmed",
                      native_bevel_options.validate_edit_recipe("fillet", {**valid_fillet, "trim_and_join": False}))
        self.assertIn("base solid",
                      native_bevel_options.validate_edit_recipe("fillet", {"kind": "fillet", "size": 0.5}))
        self.assertIn("radius laws",
                      native_bevel_options.validate_edit_recipe(
                          "chamfer", {**valid_fillet, "kind": "chamfer"}))

        solid_plan = native_bevel_options.plan_trim_and_join(True, False, False, 2)
        self.assertEqual(solid_plan, {
            "replace_input": True,
            "require_airtight": True,
            "record_trim_flag": False,
            "keep_previous_selection": True,
        })
        sheet_plan = native_bevel_options.plan_trim_and_join(False, False, True, 2)
        self.assertEqual(sheet_plan, {
            "replace_input": False,
            "require_airtight": False,
            "record_trim_flag": True,
            "keep_previous_selection": True,
        })
        with self.assertRaises(ValueError):
            native_bevel_options.plan_trim_and_join(False, True, False, 2)

    def test_direct_c_abi_short_buffer_and_missing_library_refusal(self):
        native_bevel_options._binding()
        lib = native_bevel_options._cache[2]
        fn = lib.narwhal_pure_core_bevel_face_edges_v1

        face = (ctypes.c_uint32 * 2)(4, 2)
        flags = (ctypes.c_uint32 * 2)(0, 0)
        valid = (ctypes.c_uint32 * 4)(1, 2, 3, 4)
        existing = (ctypes.c_uint32 * 1)(1)
        sentinel = native_bevel_options._SENTINEL_U32
        out_buf = (ctypes.c_uint32 * 4)(sentinel, sentinel, sentinel, sentinel)
        out_len = ctypes.c_size_t(0)
        out_added = ctypes.c_size_t(0)
        out_skipped = ctypes.c_size_t(0)

        rc_short = fn(
            face, 2, flags, 2, valid, 4, existing, 1,
            out_buf, 1,
            ctypes.byref(out_len), ctypes.byref(out_added), ctypes.byref(out_skipped),
        )
        self.assertEqual(rc_short, native_bevel_options.ERR_SHORT_BUFFER)
        self.assertEqual(out_len.value, 3)
        self.assertEqual(list(out_buf), [sentinel] * 4)

        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            native_bevel_options._reset_for_tests()
            with self.assertRaises(native_bevel_options.NativeBevelOptionsError):
                native_bevel_options.plan_trim_and_join(True, False, False, 1)


def _load_isolated_solid_commands():
    """Load real ``narwhal3d.solid_commands`` with minimal stubs for rhino3dm/OCCT/bridge.

    Binds stubs onto BOTH ``sys.modules[...]`` AND ``narwhal3d`` package attributes,
    returning ``(solid_mod, env, cleanup)`` so tests run identically whether ``rhino3dm``
    is installed (Linux CI PURE_SUITES) or absent (Windows).
    """
    pkg = sys.modules["narwhal3d"]
    mod_names = [
        "rhino3dm",
        "narwhal3d.options",
        "narwhal3d.commands",
        "narwhal3d.bridge",
        "narwhal3d.curve_inputs",
        "narwhal3d.kernel",
        "narwhal3d.solid_commands",
    ]
    saved_modules = {name: sys.modules.get(name) for name in mod_names}
    pkg_attrs = ["options", "commands", "bridge", "curve_inputs", "kernel", "solid_commands"]
    saved_pkg_attrs = {attr: getattr(pkg, attr, _MISSING) for attr in pkg_attrs}

    class FakeBrep:
        def __init__(self, tag, recipe=None, master=None):
            self.tag = tag
            self.recipe = recipe
            self.master = master if master is not None else {"tag": tag, "airtight": True, "valid": True}

    class FakeExtrusion(FakeBrep):
        pass

    r3_stub = types.ModuleType("rhino3dm")
    r3_stub.Brep = FakeBrep
    r3_stub.Extrusion = FakeExtrusion

    # Load real narwhal3d/options.py so option parsing/matching/toggles are real.
    opt_spec = importlib.util.spec_from_file_location("narwhal3d.options", ROOT / "narwhal3d" / "options.py")
    opt_mod = importlib.util.module_from_spec(opt_spec)
    opt_spec.loader.exec_module(opt_mod)

    class BaseCommand:
        options = ()
        def __init__(self):
            self.opt = {o.name: o.default for o in self.options}
            self.pending_option = None

        def begin(self, ctx):
            return self.prompt, False

        def feed(self, text, ctx):
            return self._feed(text, ctx)

        def _feed(self, text, ctx):
            if self.pending_option is not None:
                opt = self.pending_option
                self.pending_option = None
                raw = (text or "").strip()
                if not raw:
                    return f"{self.name}: kept {opt.name}={self.opt[opt.name]}", False
                val = float(raw)
                self.opt[opt.name] = val
                return self.on_option_set(opt, val, ctx)
            return "", False

        def _apply_option(self, match, ctx):
            if match.status == opt_mod.SET:
                self.opt[match.option.name] = match.value
                return self.on_option_set(match.option, match.value, ctx)
            if match.status == opt_mod.NEEDS_VALUE:
                self.pending_option = match.option
                return self.prompt, False
            if match.status == opt_mod.BRANCH:
                return self.on_mode(match.option.name, ctx)
            return match.message, False

        def on_mode(self, name, ctx):
            return f"{self.name}: {name} is not implemented yet", False

        def on_option_set(self, option, value, ctx):
            return f"{self.name}: {option.name}={value}", False

    commands_stub = types.ModuleType("narwhal3d.commands")
    commands_stub.OBJECTS = "OBJECTS"
    commands_stub.OBJECTS_MULTI = "OBJECTS_MULTI"
    commands_stub.POINT = "POINT"
    commands_stub.DISTANCE = "DISTANCE"
    commands_stub.NUMBER = "NUMBER"
    commands_stub.INTEGER = "INTEGER"
    commands_stub.STRING = "STRING"
    commands_stub.NAME = "NAME"
    commands_stub.Command = BaseCommand
    commands_stub.HeightAxisMixin = type("HeightAxisMixin", (), {})
    commands_stub.COMMANDS = {}
    commands_stub._num = lambda v: f"{float(v):g}"
    commands_stub._layer_index_of = lambda ctx, name: 0
    commands_stub._remove_object_from_scene = lambda ob: None
    commands_stub._document_tolerance = lambda ctx: 0.001
    commands_stub.parse_number = lambda raw: float(raw)
    # The real revision helpers: APPLIED must report a revision the registry observed.
    commands_stub.native_document_adapter = types.SimpleNamespace(configured=lambda: False)
    source = ast.parse((ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8"))
    source.body = [node for node in source.body if isinstance(node, ast.FunctionDef)
                   and node.name in ("_registry_revision", "_published_revision")]
    exec(compile(source, "commands.py", "exec"), commands_stub.__dict__)

    kernel_stub = types.ModuleType("narwhal3d.kernel")
    kernel_stub.KernelError = ValueError
    kernel_stub.recipe_of = lambda geom: getattr(geom, "recipe", None)
    kernel_stub.master_of = lambda geom: getattr(geom, "master", None)
    kernel_stub.honesty_problem = lambda geom: None

    # Synthetic 12-edge box topology
    edge_ends = {
        i: ((float(i), 0.0, 0.0), (float(i), 10.0, 0.0)) for i in range(1, 13)
    }
    face_map = {
        1: {"face_edges": [1, 2, 3, 4], "face_edge_flags": [0, 0, 0, 0], "valid_edges": list(range(1, 13))},
        2: {"face_edges": [5, 6, 7], "face_edge_flags": [0, native_bevel_options.EDGE_FLAG_SEAM_OR_DEGENERATE, 0], "valid_edges": list(range(1, 13))},
        3: {"face_edges": [8, 9, 10, 11], "face_edge_flags": [0, native_bevel_options.EDGE_FLAG_TANGENT, 0, 0], "valid_edges": list(range(1, 13))},
    }

    class FakeOcct:
        def edge_curves(self, operand):
            return [{"index": i} for i in range(1, operand.get("edge_count", 13))]

        def edge_midpoint(self, operand, eid):
            p0, p1 = edge_ends[eid]
            return ((p0[0] + p1[0]) / 2.0, (p0[1] + p1[1]) / 2.0, (p0[2] + p1[2]) / 2.0)

        def resolve_edge_targets(self, operand, hints, targets):
            if not isinstance(targets, (list, tuple)) or len(targets) != len(hints):
                raise ValueError("persisted edge_targets signatures are missing or mismatched")
            resolved = []
            for target in targets:
                if not isinstance(target, dict) or "id" not in target:
                    raise ValueError("persisted edge target signature is missing or malformed")
                resolved.append(int(target["id"]))
            return resolved

        def is_airtight(self, master):
            return bool(master.get("airtight", True))

        def is_valid(self, master):
            return bool(master.get("valid", True))

    fake_occt = FakeOcct()

    bridge_stub = types.ModuleType("narwhal3d.bridge")
    bridge_stub._last_decline = None
    bridge_stub._occt = lambda: fake_occt
    bridge_stub._occt_operand = lambda geom: getattr(geom, "master", None)
    bridge_stub.last_occt_decline = lambda: bridge_stub._last_decline
    bridge_stub.bevel_affected_edges_occt = lambda geom, size, edge_indices, chamfer=False: list(edge_indices)
    bridge_stub.bevel_edge_endpoints_occt = lambda geom, edge_indices: {i: list(edge_ends[i]) for i in edge_indices}
    bridge_stub.bevel_edge_sections_occt = lambda *a, **kw: None
    bridge_stub.bevel_face_edges_occt = lambda geom, face_id: face_map[face_id]

    def _fake_solid_from_recipe(recipe):
        return FakeBrep("RebuiltBase", recipe=recipe, master={"tag": "RebuiltBase", "airtight": True, "valid": True, "edge_count": 13})

    def _fake_bevel_edges_occt(geom, size, chamfer=False, edge_points=None,
                               edge_indices=None, edge_radii=None, edge_endpoints=None,
                               trim_and_join=True):
        kind = "chamfer" if chamfer else "fillet"
        recipe = {"kind": kind, "size": float(size), "a": geom.recipe}
        if edge_indices is not None:
            recipe["edges"] = list(dict.fromkeys(edge_indices))
            recipe["edge_targets"] = [{"id": i} for i in recipe["edges"]]
            if edge_radii is not None:
                recipe["edge_radii"] = [list(edge_radii.get(i, (size, size))) for i in recipe["edges"]]
                recipe["edge_endpoints"] = [list(edge_endpoints[i]) for i in recipe["edges"]]
        if not trim_and_join:
            recipe["trim_and_join"] = False
        master = {"tag": f"{kind}_out", "airtight": bool(trim_and_join), "valid": True, "edge_count": 13}
        return FakeBrep(f"{kind}_out", recipe=recipe, master=master)

    bridge_stub.solid_from_recipe_occt = _fake_solid_from_recipe
    bridge_stub.bevel_edges_occt = _fake_bevel_edges_occt

    curve_inputs_stub = types.ModuleType("narwhal3d.curve_inputs")
    curve_inputs_stub.PickSequence = type("PickSequence", (), {})

    stubs = {
        "rhino3dm": r3_stub,
        "narwhal3d.options": opt_mod,
        "narwhal3d.commands": commands_stub,
        "narwhal3d.bridge": bridge_stub,
        "narwhal3d.curve_inputs": curve_inputs_stub,
        "narwhal3d.kernel": kernel_stub,
    }
    for full_name, mod in stubs.items():
        sys.modules[full_name] = mod
        if full_name.startswith("narwhal3d."):
            setattr(pkg, full_name.split(".", 1)[1], mod)

    solid_spec = importlib.util.spec_from_file_location(
        "narwhal3d.solid_commands", ROOT / "narwhal3d" / "solid_commands.py"
    )
    solid_mod = importlib.util.module_from_spec(solid_spec)
    sys.modules["narwhal3d.solid_commands"] = solid_mod
    setattr(pkg, "solid_commands", solid_mod)
    solid_spec.loader.exec_module(solid_mod)

    def cleanup():
        for full_name, orig in saved_modules.items():
            if orig is None:
                sys.modules.pop(full_name, None)
            else:
                sys.modules[full_name] = orig
        for attr, orig in saved_pkg_attrs.items():
            if orig is _MISSING:
                if hasattr(pkg, attr):
                    delattr(pkg, attr)
            else:
                setattr(pkg, attr, orig)

    return solid_mod, {"FakeBrep": FakeBrep}, cleanup


_MISSING = object()


class _FakeModel:
    def __init__(self):
        self.file = types.SimpleNamespace(
            Settings=types.SimpleNamespace(ModelAngleToleranceRadians=0.017453292519943295)
        )
        self._objects = {}
        self._next_id = 1
        self._observed, self._revision = {}, 1

    def snapshot(self):
        """Like the real registry, the revision advances only when a change is observed."""
        if self._observed != self._objects:
            self._observed, self._revision = dict(self._objects), self._revision + 1

    def object_registry_revision(self):
        return {"revision": self._revision}

    def add(self, name, geom, oid=None):
        if oid is None:
            oid = self._next_id
            self._next_id += 1
        self._objects[name] = (oid, geom)
        return oid

    def object_id_by_name(self, name):
        entry = self._objects.get(name)
        return entry[0] if entry else None

    def remove_object(self, oid):
        for name, (cur_id, _) in list(self._objects.items()):
            if cur_id == oid:
                del self._objects[name]
                return True
        return False

    def geom_by_name(self, name):
        entry = self._objects.get(name)
        return entry[1] if entry else None

    def names(self):
        return list(self._objects.keys())


class _FakeCtx:
    def __init__(self, initial=()):
        self.model = _FakeModel()
        self.undo_captures = 0
        self.added = []
        self._selected = []
        for name, geom in initial:
            self.model.add(name, geom)

    def geom_by_name(self, name):
        return self.model.geom_by_name(name)

    def object_by_name(self, name):
        return None

    def selected_objects(self):
        return list(self._selected)

    def note_change(self, label=None):
        self.undo_captures += 1

    def add_geometry(self, geom, base_name, layer_index=None):
        self.note_change(base_name)
        name = f"{base_name}_{len(self.added) + 1}"
        self.model.add(name, geom)
        self.added.append((name, geom))
        return name, name


class BevelOptionsCommandWiringTests(unittest.TestCase):
    def setUp(self):
        native_bevel_options._reset_for_tests()
        self.solid, self.env, cleanup = _load_isolated_solid_commands()
        self.addCleanup(cleanup)
        self.solid._EdgeBevelCmd._previous_selection = None
        self.FakeBrep = self.env["FakeBrep"]

    def _box(self, tag="Box"):
        return self.FakeBrep(
            tag,
            recipe={"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0},
            master={"tag": tag, "airtight": True, "valid": True, "edge_count": 13},
        )

    def test_face_edges_selects_non_seam_edges_and_skips_seams(self):
        ctx = _FakeCtx([("Box", self._box())])
        cmd = self.solid.FilletEdgeCmd()
        cmd.begin(ctx)

        # Outside FaceEdges mode, pick_face returns None so normal picking is untouched.
        self.assertIsNone(cmd.pick_face("Box", 1, None, ctx))

        msg, done = cmd.feed("FaceEdges", ctx)
        self.assertFalse(done)
        self.assertIn("pick a face", msg)
        self.assertTrue(cmd._face_edges_mode)
        # While in FaceEdges mode, pick_edge yields to pick_face.
        self.assertIsNone(cmd.pick_edge("Box", 1, (1, 5, 0), "plain", ctx))

        msg, done = cmd.pick_face("Box", 2, None, ctx)
        self.assertFalse(done)
        self.assertFalse(cmd._face_edges_mode)
        self.assertEqual(list(cmd._edge_points), [5, 7])
        self.assertIn("skipped 1 seam/degenerate/tangent", msg)

        # Commit produces exact solid in one Undo boundary
        cmd.feed("", ctx)
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done)
        self.assertIn("Filleted 2 edge(s)", msg)
        self.assertNotIn("Box", ctx.model.names())
        self.assertEqual(len(ctx.added), 1)
        self.assertEqual(ctx.added[0][1].recipe["edges"], [5, 7])

    def test_trim_and_join_no_keeps_input_solid_and_records_recipe(self):
        ctx = _FakeCtx([("Box", self._box())])
        cmd = self.solid.ChamferEdgeCmd()
        cmd.begin(ctx)
        cmd.feed("NextChamferDistance=0.5", ctx)
        cmd.pick_edge("Box", 1, (1, 5, 0), "plain", ctx)
        cmd.feed("", ctx)  # -> EDIT_HANDLES

        msg, done = cmd.feed("TrimAndJoin=No", ctx)
        self.assertFalse(done)
        self.assertIs(cmd.opt["TrimAndJoin"], False)
        self.assertIn("TrimAndJoin=No", msg)

        msg, done = cmd.feed("", ctx)
        self.assertTrue(done)
        self.assertIn("Chamfered 1 edge(s)", msg)
        # Input solid remains intact; untrimmed bevel surface is added separately
        self.assertIn("Box", ctx.model.names())
        self.assertEqual(len(ctx.added), 1)
        out_geom = ctx.added[0][1]
        self.assertIs(out_geom.recipe["trim_and_join"], False)
        self.assertIs(out_geom.master["airtight"], False)

    def test_previous_edge_selection_recalls_committed_edges_and_refuses_when_empty(self):
        ctx = _FakeCtx([("Box", self._box())])
        cmd0 = self.solid.FilletEdgeCmd()
        cmd0.begin(ctx)
        msg, done = cmd0.feed("PreviousEdgeSelection", ctx)
        self.assertFalse(done)
        self.assertIn("no previous edge selection", msg)

        # Commit with TrimAndJoin=No so Box remains in the document with same owner_id
        cmd0.pick_edge("Box", 1, (1, 5, 0), "plain", ctx)
        cmd0.pick_edge("Box", 3, (3, 5, 0), "plain", ctx)
        cmd0.feed("", ctx)
        cmd0.feed("TrimAndJoin=No", ctx)
        cmd0.feed("", ctx)

        cmd1 = self.solid.ChamferEdgeCmd()
        cmd1.begin(ctx)
        msg, done = cmd1.feed("PreviousEdgeSelection", ctx)
        self.assertFalse(done)
        self.assertEqual(list(cmd1._edge_points), [1, 3])
        self.assertIn("added 2", msg)

    def test_edit_loads_recipe_backed_solid_and_refuses_invalid_targets(self):
        base_recipe = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}
        fillet_recipe = {
            "kind": "fillet",
            "size": 0.5,
            "a": base_recipe,
            "edges": [1, 2],
            "edge_targets": [{"id": 1}, {"id": 2}],
        }
        chamfer_recipe = {
            "kind": "chamfer",
            "size": 0.5,
            "a": base_recipe,
            "edges": [1],
            "edge_targets": [{"id": 1}],
        }
        ctx = _FakeCtx([
            ("Filleted_1", self.FakeBrep("Filleted_1", recipe=fillet_recipe)),
            ("Chamfered_1", self.FakeBrep("Chamfered_1", recipe=chamfer_recipe)),
            ("Bare", self.FakeBrep("Bare", recipe=None)),
        ])

        cmd = self.solid.FilletEdgeCmd()
        cmd.begin(ctx)
        msg, done = cmd.feed("Edit", ctx)
        self.assertFalse(done)
        self.assertTrue(cmd._edit_mode)

        # Mismatched chamfer and bare solid are refused cleanly
        msg, done = cmd.feed("Chamfered_1", ctx)
        self.assertFalse(done)
        self.assertIn("not a matching fillet", msg)
        msg, done = cmd.feed("Bare", ctx)
        self.assertFalse(done)
        self.assertIn("no rebuildable fillet recipe", msg)

        # Valid filleted solid loads into EDIT_HANDLES
        msg, done = cmd.feed("Filleted_1", ctx)
        self.assertFalse(done)
        self.assertEqual(cmd.phase, cmd.EDIT_HANDLES)
        self.assertEqual(list(cmd._edge_points), [1, 2])
        self.assertEqual(cmd._edge_radii[1], (0.5, 0.5))

        # TrimAndJoin=No is explicitly refused during in-place Edit
        msg, done = cmd.feed("TrimAndJoin=No", ctx)
        self.assertFalse(done)
        self.assertIs(cmd.opt["TrimAndJoin"], True)
        self.assertIn("not supported while editing", msg)

        # Adjust handle radius and commit replaces Filleted_1 in place
        orig_oid = ctx.model.object_id_by_name("Filleted_1")
        msg, done = cmd.set_handle_radius(("Filleted_1", 1, 0), 0.75, ctx)
        self.assertFalse(done)
        msg, done = cmd.feed("", ctx)
        self.assertTrue(done)
        self.assertNotEqual(ctx.model.object_id_by_name("Filleted_1"), orig_oid)
        self.assertEqual(len(ctx.added), 1)
        self.assertIs(ctx.geom_by_name("Filleted_1"), ctx.added[0][1])
        self.assertEqual(ctx.added[0][1].recipe["a"], base_recipe)
        self.assertEqual(ctx.added[0][1].recipe["edge_radii"], [[0.75, 0.5], [0.5, 0.5]])

    def test_face_edges_skips_g1_tangent_edges(self):
        ctx = _FakeCtx([("Box", self._box())])
        cmd = self.solid.FilletEdgeCmd()
        cmd.begin(ctx)
        cmd.feed("FaceEdges", ctx)
        msg, done = cmd.pick_face("Box", 3, None, ctx)
        self.assertFalse(done)
        self.assertEqual(list(cmd._edge_points), [8, 10, 11])
        self.assertNotIn(9, cmd._edge_points)
        self.assertIn("skipped 1 seam/degenerate/tangent", msg)

    def test_previous_edge_selection_recalls_cancelled_edges(self):
        ctx = _FakeCtx([("Box", self._box())])
        cmd0 = self.solid.FilletEdgeCmd()
        cmd0.begin(ctx)
        cmd0.pick_edge("Box", 2, (2, 5, 0), "plain", ctx)
        cmd0.pick_edge("Box", 4, (4, 5, 0), "plain", ctx)
        cmd0.on_cancel()

        cmd1 = self.solid.ChamferEdgeCmd()
        cmd1.begin(ctx)
        msg, done = cmd1.feed("PreviousEdgeSelection", ctx)
        self.assertFalse(done)
        self.assertEqual(list(cmd1._edge_points), [2, 4])
        self.assertIn("added 2", msg)

    def test_edit_refuses_missing_edge_targets_without_falling_back_to_raw_edges(self):
        base_recipe = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}
        legacy_recipe = {
            "kind": "fillet",
            "size": 0.5,
            "a": base_recipe,
            "edges": [1, 2],
        }
        ctx = _FakeCtx([("Legacy", self.FakeBrep("Legacy", recipe=legacy_recipe))])
        cmd = self.solid.FilletEdgeCmd()
        cmd.begin(ctx)
        cmd.feed("Edit", ctx)
        msg, done = cmd.feed("Legacy", ctx)
        self.assertFalse(done)
        self.assertIn("cannot edit Legacy", msg)
        self.assertEqual(cmd.phase, cmd.SELECT_EDGES)

    def test_edit_enter_uses_selected_object_name_and_cancel_preserves_previous_selection(self):
        base_recipe = {"kind": "box", "dx": 10.0, "dy": 10.0, "dz": 10.0}
        fillet_recipe = {
            "kind": "fillet",
            "size": 0.5,
            "a": base_recipe,
            "edges": [1, 2],
            "edge_targets": [{"id": 1}, {"id": 2}],
        }
        ctx = _FakeCtx([
            ("Box", self._box()),
            ("Filleted_1", self.FakeBrep("Filleted_1", recipe=fillet_recipe)),
        ])
        prior = {
            "document": ctx.model.file,
            "owner_id": ctx.model.object_id_by_name("Box"),
            "owner_name": "Box",
            "edges": (3, 4),
        }
        self.solid._EdgeBevelCmd._previous_selection = prior
        ctx._selected = [types.SimpleNamespace(name="Filleted_1")]

        cmd = self.solid.FilletEdgeCmd()
        cmd.begin(ctx)
        cmd.feed("Edit", ctx)
        msg, done = cmd.feed("", ctx)
        self.assertFalse(done)
        self.assertEqual(cmd.phase, cmd.EDIT_HANDLES)
        self.assertEqual(cmd._owner_name, "Filleted_1")
        self.assertEqual(list(cmd._edge_points), [1, 2])
        self.assertIn("Editing Filleted_1", msg)

        # Cancelling Edit must not record base-solid edge IDs under Filleted_1's owner_id.
        cmd.on_cancel()
        self.assertEqual(self.solid._EdgeBevelCmd._previous_selection, prior)

    def _ready(self, cls="FilletEdgeCmd", trim="Yes"):
        """One edge picked at 0.5, in EDIT_HANDLES, with its candidate already built."""
        ctx = _FakeCtx([("Box", self._box())])
        cmd = getattr(self.solid, cls)()
        cmd.begin(ctx)
        cmd.feed(f"{cmd.size_option}=0.5", ctx)
        cmd.pick_edge("Box", 1, (1, 5, 0), "plain", ctx)
        cmd.feed("", ctx)
        cmd.feed(f"TrimAndJoin={trim}", ctx)
        return cmd, ctx

    def test_published_geometry_is_built_from_the_native_effect_payload(self):
        session = self.solid.native_command.Session
        real = session.effect_points
        for cls, law, expected in (
                ("FilletEdgeCmd", (0.75, 0.25), [[0.75, 0.25]]),
                ("ChamferEdgeCmd", (0.75, 0.75), None)):
            with self.subTest(command=cls):
                cmd, ctx = self._ready(cls)
                with unittest.mock.patch.object(
                        session, "effect_points",
                        lambda s, reply, law=law: [real(s, reply)[0], (1.0, *law)]):
                    msg, done = cmd.feed("", ctx)
                self.assertTrue(done, msg)
                recipe = ctx.added[0][1].recipe
                self.assertEqual(recipe["edges"], [1])
                self.assertEqual(recipe["size"], 0.75)
                self.assertEqual(recipe.get("edge_radii"), expected)

    def test_native_effect_flags_decide_publication(self):
        session = self.solid.native_command.Session
        real = session.effect_points
        cmd, ctx = self._ready()
        # TRIM_AND_JOIN alone: the owner stays and nothing is remembered.
        with unittest.mock.patch.object(
                session, "effect_points",
                lambda s, reply: [(0.5, 1.0, 1.0)] + real(s, reply)[1:]):
            self.assertTrue(cmd.feed("", ctx)[1])
        self.assertEqual(ctx.model.names(), ["Box", "Filleted_1"])
        self.assertIsNone(self.solid._EdgeBevelCmd._previous_selection)
        cmd, ctx = self._ready()
        self.assertTrue(cmd.feed("", ctx)[1])
        self.assertEqual(ctx.model.names(), ["Filleted_1"])
        self.assertEqual(self.solid._EdgeBevelCmd._previous_selection["edges"], (1,))

    def test_effect_is_claimed_once_before_the_document_changes(self):
        native = self.solid.native_command
        real = native.Session.effect_points
        seen = {}
        cmd, ctx = self._ready()
        publish = ctx.add_geometry

        def points(session, reply):
            seen.update(session=session, reply=reply)
            return real(session, reply)

        def add_geometry(*args, **kwargs):
            with self.assertRaises(native.CommandError):
                seen["session"].claim(seen["reply"], seen["reply"].effect_revision)
            seen["refused"] = True
            return publish(*args, **kwargs)

        ctx.add_geometry = add_geometry
        with unittest.mock.patch.object(native.Session, "effect_points", points):
            self.assertTrue(cmd.feed("", ctx)[1])
        self.assertTrue(seen["refused"])

    def test_native_refusals_leave_the_mirrored_state_alone(self):
        cmd, ctx = self._ready()
        ctx.model.add("Other", self._box("Other"))
        before = cmd._state
        msg, done = cmd.pick_edge("Box", 2, (2, 5, 0), "plain", ctx)
        self.assertEqual((msg, done), (
            "FilletEdge: choose SelectEdges before changing edge selection", False))
        cmd.feed("SelectEdges", ctx)
        msg, done = cmd.pick_edge("Other", 2, (2, 5, 0), "plain", ctx)
        self.assertIn("belongs to Other, but the first edge belongs to Box", msg)
        self.assertEqual((cmd._owner_name, cmd._state.edges), ("Box", before.edges))
        self.assertEqual(cmd._edge_radii, {1: (0.5, 0.5)})
        self.assertEqual(list(cmd._edge_points), [1])

    def test_every_option_runs_without_a_python_fallback(self):
        native = self.solid.native_command
        for name in ("execute", "on_mode", "on_option_set"):
            self.assertNotIn(name, vars(self.solid._EdgeBevelCmd))
        for cls in (self.solid.FilletEdgeCmd, self.solid.ChamferEdgeCmd):
            ctx = _FakeCtx([("Box", self._box())])
            cmd = cls()
            cmd.begin(ctx)
            session = cmd._native
            for line in ("ChainEdges", "AutoChain=No", "ChainContinuity=Position",
                         "Direction=Forward", "AngleTolerance=5", "GapTolerance=0.5",
                         "PreviousEdgeSelection", "FaceEdges", "", "Edit", "", "SelectEdges"):
                _msg, done = cmd.feed(line, ctx)
                self.assertFalse(done, line)
                self.assertIs(cmd._native, session, line)
            self.assertEqual(cmd._state.pick, native.BEVEL_PICK_EDGES)
            self.assertEqual((cmd.opt["AutoChain"], cmd.opt["ChainContinuity"], cmd.opt["Direction"],
                              cmd.opt["AngleTolerance"], cmd.opt["GapTolerance"]),
                             (False, "Position", "Forward", 5.0, 0.5))

    def test_history_option_remains_explicitly_refused(self):
        ctx = _FakeCtx([("Box", self._box())])
        for cls in (self.solid.FilletEdgeCmd, self.solid.ChamferEdgeCmd):
            cmd = cls()
            cmd.begin(ctx)
            msg, done = cmd.feed("History", ctx)
            self.assertFalse(done)
            self.assertIn("History is not implemented yet", msg)
            self.assertEqual(ctx.added, [])


def _load_isolated_curve_fillet_commands():
    """Load real ``narwhal3d.fillet`` plus real ``_TwoCurveCmd`` / ``FilletCmd`` / ``ChamferCmd``
    from ``narwhal3d/commands.py`` backed by the real ``narwhal_pure_core`` DLL and a lightweight
    in-memory ``rhino3dm`` geometry stub (runs identically with or without ``rhino3dm``).
    """
    pkg = sys.modules["narwhal3d"]
    mod_names = ["rhino3dm", "narwhal3d.options", "narwhal3d.fillet", "narwhal3d.intersect"]
    saved_modules = {name: sys.modules.get(name) for name in mod_names}
    pkg_attrs = ["options", "fillet", "intersect"]
    saved_pkg_attrs = {attr: getattr(pkg, attr, _MISSING) for attr in pkg_attrs}

    class Point3d:
        def __init__(self, x, y, z):
            self.X, self.Y, self.Z = float(x), float(y), float(z)

    class Plane:
        def __init__(self, origin=(0, 0, 0), x=(1, 0, 0), y=(0, 1, 0), z=(0, 0, 1)):
            self.Origin = Point3d(*origin)
            self.XAxis = Point3d(*x)
            self.YAxis = Point3d(*y)
            self.ZAxis = Point3d(*z)

    class Curve:
        IsClosed = False

        def IsLinear(self):
            return False

        def TryGetArc(self):
            return None

    class LineCurve(Curve):
        def __init__(self, p0, p1):
            self.PointAtStart = p0
            self.PointAtEnd = p1

        def IsLinear(self):
            return True

    class Arc:
        def __init__(self, p0, mid, p1, center=None, radius=None, plane=None, sa=0.0, ea=0.0):
            if center is None:
                # 3-point circle center in XY plane (exact for test verification)
                ax, ay, az = p0.X, p0.Y, p0.Z
                bx, by = mid.X, mid.Y
                cx, cy = p1.X, p1.Y
                d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by))
                if abs(d) < 1e-12:
                    self._valid = False
                    return
                ux = ((ax * ax + ay * ay) * (by - cy) + (bx * bx + by * by) * (cy - ay) + (cx * cx + cy * cy) * (ay - by)) / d
                uy = ((ax * ax + ay * ay) * (cx - bx) + (bx * bx + by * by) * (ax - cx) + (cx * cx + cy * cy) * (bx - ax)) / d
                center = Point3d(ux, uy, az)
                radius = math.hypot(ax - ux, ay - uy)
                plane = Plane((ux, uy, az))
                sa = math.atan2(ay - uy, ax - ux)
                ea = math.atan2(cy - uy, cx - ux)
            self._valid = True
            self.Center = center
            self.Radius = float(radius)
            self.Plane = plane
            self.StartAngle = float(sa)
            self.EndAngle = float(ea)
            self.IsCircle = False
            self.StartPoint = p0
            self.EndPoint = p1

    class NurbsCurve(Curve):
        def __init__(self, arc):
            self._arc = arc
            self.PointAtStart = arc.StartPoint
            self.PointAtEnd = arc.EndPoint

        @staticmethod
        def CreateFromArc(arc):
            if not getattr(arc, "_valid", True):
                return None
            return NurbsCurve(arc)

        def TryGetArc(self):
            return self._arc

    class PolyCurve(Curve):
        def __init__(self):
            self.segments = []

        def Append(self, seg):
            self.segments.append(seg)
            return True

        def RemoveNesting(self):
            return True

        @property
        def PointAtStart(self):
            return self.segments[0].PointAtStart

        @property
        def PointAtEnd(self):
            return self.segments[-1].PointAtEnd

    r3_stub = types.ModuleType("rhino3dm")
    r3_stub.Point3d = Point3d
    r3_stub.Plane = Plane
    r3_stub.Curve = Curve
    r3_stub.LineCurve = LineCurve
    r3_stub.Arc = Arc
    r3_stub.NurbsCurve = NurbsCurve
    r3_stub.PolyCurve = PolyCurve

    opt_spec = importlib.util.spec_from_file_location("narwhal3d.options", ROOT / "narwhal3d" / "options.py")
    opt_mod = importlib.util.module_from_spec(opt_spec)
    opt_spec.loader.exec_module(opt_mod)

    isc_stub = types.ModuleType("narwhal3d.intersect")
    isc_stub.curve_curve = lambda a, b, tol=1e-6: []

    sys.modules["rhino3dm"] = r3_stub
    sys.modules["narwhal3d.options"] = opt_mod
    sys.modules["narwhal3d.intersect"] = isc_stub
    setattr(pkg, "options", opt_mod)
    setattr(pkg, "intersect", isc_stub)

    fillet_spec = importlib.util.spec_from_file_location("narwhal3d.fillet", ROOT / "narwhal3d" / "fillet.py")
    fillet_mod = importlib.util.module_from_spec(fillet_spec)
    sys.modules["narwhal3d.fillet"] = fillet_mod
    setattr(pkg, "fillet", fillet_mod)
    fillet_spec.loader.exec_module(fillet_mod)

    # Extract real _TwoCurveCmd, FilletCmd, ChamferCmd from narwhal3d/commands.py
    cmd_src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
    tree = ast.parse(cmd_src, filename="commands.py")
    wanted = {"_TwoCurveCmd", "FilletCmd", "ChamferCmd"}
    extracted = ast.Module(
        body=[n for n in tree.body if isinstance(n, ast.ClassDef) and n.name in wanted],
        type_ignores=[],
    )

    class BaseCmd:
        options = ()
        steps = ()

        def __init__(self):
            self.opt = {o.name: o.default for o in self.options}
            self.args = []
            self.step_index = 0
            self.pick_points = {}

        def begin(self, ctx):
            return "", False

        def on_option_set(self, option, value, ctx):
            return f"{self.name}: {option.name}={value}", False

        def _autoclose_tolerance(self, ctx):
            return 1e-6

        def _feed_objects_step(self, text, ctx):
            self.args.append(text)
            self.step_index += 1
            if self.step_index >= len(self.steps):
                return self.execute(ctx)
            return "", False

        def _feed(self, text, ctx):
            match = opt_mod.match(text, self.options, self.opt)
            if match is not None and match.status != opt_mod.NONE:
                if match.status == opt_mod.SET:
                    self.opt[match.option.name] = match.value
                    res = self.on_option_set(match.option, match.value, ctx)
                    return res if res is not None else ("", False)
                if match.status == opt_mod.BRANCH:
                    return self.on_mode(match.option.name, ctx)
                return match.message, False
            return self._feed_objects_step(text, ctx)

        def feed(self, text, ctx):
            return self._feed(text, ctx)

    bridge_ns = types.SimpleNamespace(
        fillet_curves=fillet_mod.fillet_curves,
        chamfer_curves=fillet_mod.chamfer_curves,
    )

    def _replace_curve(ctx, name, new_curves, base="Curve", keep_selection=False):
        ctx.note_change(base)
        oid = ctx.model.object_id_by_name(name)
        if oid is not None:
            ctx.model.remove_object(oid)
        out_names = []
        for g in new_curves:
            _n, nm = ctx.add_geometry(g, base, 0)
            out_names.append(nm)
        return out_names

    ns = {
        "Command": BaseCmd,
        "NarwhalContext": object,
        "OBJECTS": "OBJECTS",
        "NUMBER": "NUMBER",
        "opts": opt_mod,
        "r3": r3_stub,
        "bridge": bridge_ns,
        "_num": lambda v: f"{float(v):g}",
        "_layer_index_of": lambda ctx, name: 0,
        "_replace_curve": _replace_curve,
    }
    exec(compile(extracted, "commands.py", "exec"), ns)

    def cleanup():
        for full_name, orig in saved_modules.items():
            if orig is None:
                sys.modules.pop(full_name, None)
            else:
                sys.modules[full_name] = orig
        for attr, orig in saved_pkg_attrs.items():
            if orig is _MISSING:
                if hasattr(pkg, attr):
                    delattr(pkg, attr)
            else:
                setattr(pkg, attr, orig)

    return ns, fillet_mod, r3_stub, cleanup


class _UndoableCurveCtx(_FakeCtx):
    """Context with real command-level Undo snapshot (coalescing per-command note_change)."""

    def __init__(self, initial=()):
        super().__init__(initial)
        self._undo_stack = []
        self._in_command = False

    def begin_command(self):
        self._in_command = False

    def note_change(self, label=None):
        if not self._in_command:
            self._undo_stack.append(dict(self.model._objects))
            self._in_command = True
        self.undo_captures += 1

    def undo(self):
        self.model._objects = self._undo_stack.pop()


class CurveFilletChamferExtendArcsByTests(unittest.TestCase):
    def setUp(self):
        self.ns, self.fillet, self.r3, cleanup = _load_isolated_curve_fillet_commands()
        self.addCleanup(cleanup)

    def _short_arc_and_line(self):
        r3 = self.r3
        arc = r3.Arc(
            r3.Point3d(10.0, 0.0, 0.0),
            r3.Point3d(10.0 * math.sqrt(0.5), 10.0 * math.sqrt(0.5), 0.0),
            r3.Point3d(0.0, 10.0, 0.0),
            center=r3.Point3d(0.0, 0.0, 0.0),
            radius=10.0,
            plane=r3.Plane(),
            sa=0.0,
            ea=math.pi / 2.0,
        )
        arc_crv = r3.NurbsCurve.CreateFromArc(arc)
        line_crv = r3.LineCurve(r3.Point3d(-5.0, 20.0, 0.0), r3.Point3d(-5.0, 30.0, 0.0))
        return arc_crv, line_crv

    def test_fillet_cmd_extend_arcs_by_line_and_single_undo(self):
        arc_crv, line_crv = self._short_arc_and_line()
        ctx = _UndoableCurveCtx([("ArcA", arc_crv), ("LineB", line_crv)])
        initial_names = list(ctx.model.names())

        # ExtendArcsBy=Arc (the documented default, BH-0018) runs the short arc on along
        # its own circle -- one exact arc, radius 10 kept -- and extends the line straight.
        cmd_arc = self.ns["FilletCmd"]()
        cmd_arc.opt["Radius"] = 1.0
        cmd_arc.args = ["ArcA", "LineB"]
        ctx.begin_command()
        msg_arc, done_arc = cmd_arc.execute(ctx)
        self.assertTrue(done_arc)
        self.assertIn("fillet R1", msg_arc)
        arcs = [g.TryGetArc() for _, g in ctx.added if hasattr(g, "TryGetArc") and g.TryGetArc()]
        radii = sorted(round(a.Radius, 9) for a in arcs)
        self.assertEqual(radii, [1.0, 10.0])
        self.assertAlmostEqual(ctx.added[-1][1].TryGetArc().Center.Y, 105 ** 0.5, delta=1e-9)
        ctx.undo()
        self.assertEqual(ctx.model.names(), initial_names)
        ctx.added.clear()
        ctx._undo_stack.clear()

        # Invalid and out-of-scope options stay explicitly refused by name.
        cmd = self.ns["FilletCmd"]()
        cmd.opt["Radius"] = 1.0
        msg_other, done_other = cmd.feed("ExtendOtherCurvesBy=Arc", ctx)
        self.assertFalse(done_other)
        # ExtendOtherCurvesBy (Line/Smooth) is implemented (cmdgeo); Arc is not a choice.
        self.assertIn("ExtendOtherCurvesBy must be one of Line, Smooth (got 'Arc')", msg_other)
        msg_dyn, done_dyn = cmd.feed("Dynamic=Yes", ctx)
        self.assertFalse(done_dyn)
        self.assertTrue(cmd.opt["Dynamic"])
        msg_dyn_no, done_dyn_no = cmd.feed("Dynamic=No", ctx)
        self.assertFalse(done_dyn_no)
        self.assertFalse(cmd.opt["Dynamic"])
        _ = (msg_dyn, msg_dyn_no)

        # ExtendArcsBy=Line succeeds, places fillet center at (-4, 11), extends arc with tangent line.
        msg_opt, done_opt = cmd.feed("ExtendArcsBy=Line", ctx)
        self.assertFalse(done_opt)
        self.assertEqual(cmd.opt["ExtendArcsBy"], "Line")
        ctx.begin_command()
        cmd.args = ["ArcA", "LineB"]
        msg, done = cmd.execute(ctx)
        self.assertTrue(done)
        self.assertIn("fillet R1", msg)

        fillet_geom = ctx.added[-1][1]
        c = fillet_geom.TryGetArc().Center
        self.assertAlmostEqual(c.X, -4.0, delta=1e-9)
        self.assertAlmostEqual(c.Y, 11.0, delta=1e-9)
        self.assertAlmostEqual(c.Z, 0.0, delta=1e-9)

        # Extended arc is a PolyCurve of [original arc, tangent line (0,10)->(-4,10)].
        ext_arc = next(g for _, g in ctx.added if isinstance(g, self.r3.PolyCurve))
        self.assertEqual(len(ext_arc.segments), 2)
        seg_line = ext_arc.segments[1]
        self.assertAlmostEqual(seg_line.PointAtStart.X, 0.0, delta=1e-9)
        self.assertAlmostEqual(seg_line.PointAtStart.Y, 10.0, delta=1e-9)
        self.assertAlmostEqual(seg_line.PointAtEnd.X, -4.0, delta=1e-9)
        self.assertAlmostEqual(seg_line.PointAtEnd.Y, 10.0, delta=1e-9)

        # Single Undo restores the exact original state.
        self.assertEqual(len(ctx._undo_stack), 1)
        ctx.undo()
        self.assertEqual(ctx.model.names(), initial_names)
        self.assertIs(ctx.geom_by_name("ArcA"), arc_crv)
        self.assertIs(ctx.geom_by_name("LineB"), line_crv)

    def test_chamfer_cmd_extend_arcs_by_line_and_single_undo(self):
        arc_crv, line_crv = self._short_arc_and_line()
        ctx = _UndoableCurveCtx([("ArcA", arc_crv), ("LineB", line_crv)])
        initial_names = list(ctx.model.names())

        cmd = self.ns["ChamferCmd"]()
        cmd.distances = [1.0, 1.0]
        msg_other, done_other = cmd.feed("ExtendOtherCurvesBy=Arc", ctx)
        self.assertFalse(done_other)
        # ExtendOtherCurvesBy (Line/Smooth) is implemented (cmdgeo); Arc is not a choice.
        self.assertIn("ExtendOtherCurvesBy must be one of Line, Smooth (got 'Arc')", msg_other)

        msg_opt, done_opt = cmd.feed("ExtendArcsBy=Line", ctx)
        self.assertFalse(done_opt)
        self.assertEqual(cmd.opt["ExtendArcsBy"], "Line")
        ctx.begin_command()
        cmd.args = ["ArcA", "LineB"]
        msg, done = cmd.execute(ctx)
        self.assertTrue(done)
        self.assertIn("chamfer 1,1", msg)

        chamfer_seg = ctx.added[-1][1]
        self.assertIsInstance(chamfer_seg, self.r3.LineCurve)
        self.assertAlmostEqual(chamfer_seg.PointAtStart.X, -4.0, delta=1e-9)
        self.assertAlmostEqual(chamfer_seg.PointAtStart.Y, 10.0, delta=1e-9)
        self.assertAlmostEqual(chamfer_seg.PointAtEnd.X, -5.0, delta=1e-9)
        self.assertAlmostEqual(chamfer_seg.PointAtEnd.Y, 11.0, delta=1e-9)

        # Single Undo restores original state.
        self.assertEqual(len(ctx._undo_stack), 1)
        ctx.undo()
        self.assertEqual(ctx.model.names(), initial_names)
        self.assertIs(ctx.geom_by_name("ArcA"), arc_crv)
        self.assertIs(ctx.geom_by_name("LineB"), line_crv)

    def _assert_start_extended_polycurve(self, ext_arc, arc_crv):
        self.assertEqual(len(ext_arc.segments), 2)
        seg_line, seg_arc = ext_arc.segments
        self.assertIsInstance(seg_line, self.r3.LineCurve)
        self.assertIs(seg_arc, arc_crv)
        self.assertAlmostEqual(seg_line.PointAtStart.X, 10.0, delta=1e-9)
        self.assertAlmostEqual(seg_line.PointAtStart.Y, -4.0, delta=1e-9)
        self.assertAlmostEqual(seg_line.PointAtEnd.X, 10.0, delta=1e-9)
        self.assertAlmostEqual(seg_line.PointAtEnd.Y, 0.0, delta=1e-9)
        # Continuous join: extension segment end meets original arc start.
        self.assertAlmostEqual(seg_line.PointAtEnd.X, seg_arc.PointAtStart.X, delta=1e-9)
        self.assertAlmostEqual(seg_line.PointAtEnd.Y, seg_arc.PointAtStart.Y, delta=1e-9)
        self.assertAlmostEqual(ext_arc.PointAtStart.X, 10.0, delta=1e-9)
        self.assertAlmostEqual(ext_arc.PointAtStart.Y, -4.0, delta=1e-9)
        self.assertAlmostEqual(ext_arc.PointAtEnd.X, 0.0, delta=1e-9)
        self.assertAlmostEqual(ext_arc.PointAtEnd.Y, 10.0, delta=1e-9)

    def test_fillet_cmd_extend_arc_start_by_line(self):
        arc_crv, _ = self._short_arc_and_line()
        line_start = self.r3.LineCurve(self.r3.Point3d(20.0, -5.0, 0.0), self.r3.Point3d(30.0, -5.0, 0.0))
        ctx = _UndoableCurveCtx([("ArcA", arc_crv), ("LineS", line_start)])

        cmd = self.ns["FilletCmd"]()
        cmd.opt["Radius"] = 1.0
        cmd.feed("ExtendArcsBy=Line", ctx)
        ctx.begin_command()
        cmd.args = ["ArcA", "LineS"]
        msg, done = cmd.execute(ctx)
        self.assertTrue(done)
        self.assertIn("fillet R1", msg)

        fillet_geom = ctx.added[-1][1]
        c = fillet_geom.TryGetArc().Center
        self.assertAlmostEqual(c.X, 11.0, delta=1e-9)
        self.assertAlmostEqual(c.Y, -4.0, delta=1e-9)
        ext_arc = next(g for _, g in ctx.added if isinstance(g, self.r3.PolyCurve))
        self._assert_start_extended_polycurve(ext_arc, arc_crv)

    def test_chamfer_cmd_extend_arc_start_by_line(self):
        arc_crv, _ = self._short_arc_and_line()
        line_start = self.r3.LineCurve(self.r3.Point3d(20.0, -5.0, 0.0), self.r3.Point3d(30.0, -5.0, 0.0))
        ctx = _UndoableCurveCtx([("ArcA", arc_crv), ("LineS", line_start)])

        cmd = self.ns["ChamferCmd"]()
        cmd.distances = [1.0, 1.0]
        cmd.feed("ExtendArcsBy=Line", ctx)
        ctx.begin_command()
        cmd.args = ["ArcA", "LineS"]
        msg, done = cmd.execute(ctx)
        self.assertTrue(done)
        self.assertIn("chamfer 1,1", msg)

        chamfer_seg = ctx.added[-1][1]
        self.assertIsInstance(chamfer_seg, self.r3.LineCurve)
        self.assertAlmostEqual(chamfer_seg.PointAtStart.X, 10.0, delta=1e-9)
        self.assertAlmostEqual(chamfer_seg.PointAtStart.Y, -4.0, delta=1e-9)
        self.assertAlmostEqual(chamfer_seg.PointAtEnd.X, 11.0, delta=1e-9)
        self.assertAlmostEqual(chamfer_seg.PointAtEnd.Y, -5.0, delta=1e-9)
        ext_arc = next(g for _, g in ctx.added if isinstance(g, self.r3.PolyCurve))
        self._assert_start_extended_polycurve(ext_arc, arc_crv)


if __name__ == "__main__":
    unittest.main(verbosity=2)
