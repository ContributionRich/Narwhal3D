"""Tests for curve Offset corner styles (`Round`, `Smooth`) and options
(`Cap=Flat|Round`, `Loose`, `Trim`, `OutputLayer=Current|Input`).

Covers:
1. Direct Rust C ABI (`narwhal_pure_core`) parity & refusal tests via
   `narwhal3d.native_offset_corners` (runs on all platforms with a built
   pure-core library, including Windows hosts without `rhino3dm`).
2. Full `offset.curve_offset`, `bridge.offset_curve`, and `OffsetCmd` tests
   (including `Trim=Yes` default, `Trim=No` non-polyline refusal,
   `OutputLayer=Input`, `Cap=Flat|Round` closed-curve refusal, and exact
   `rhino3dm` curve verification) whenever `rhino3dm` is available.
"""
from __future__ import annotations

import ast
import copy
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

pkg = sys.modules.get("narwhal3d")
if pkg is None:
    pkg = types.ModuleType("narwhal3d")
    pkg.__path__ = [str(ROOT / "narwhal3d")]
    sys.modules["narwhal3d"] = pkg


def _load(name: str, rel: str):
    if name in sys.modules:
        return sys.modules[name]
    spec = importlib.util.spec_from_file_location(name, str(ROOT / rel))
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def _ensure_native_env():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return
    lib_name = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else ("libnarwhal_pure_core.so")
    )
    candidates = [
        ROOT / "narwhal3d" / "native" / lib_name,
        ROOT / "native" / "pure_core" / "target" / "release" / lib_name,
        ROOT / "native" / "pure_core" / "target" / "debug" / lib_name,
    ]
    for cand in candidates:
        if cand.is_file():
            os.environ["NARWHAL_PURE_CORE"] = str(cand)
            return


_ensure_native_env()
native_offset_corners = _load("narwhal3d.native_offset_corners", "narwhal3d/native_offset_corners.py")
native_project = _load("narwhal3d.native_project", "narwhal3d/native_project.py")
options_mod = _load("narwhal3d.options", "narwhal3d/options.py")

try:
    import rhino3dm as r3
    HAS_RHINO3DM = True
except ImportError:
    r3 = None
    HAS_RHINO3DM = False


def _dist(a, b):
    return math.dist(a, b)


def _sub(a, b):
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _cross(a, b):
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


class TestNativeOffsetCornersABI(unittest.TestCase):
    """Required Rust DLL parity, geometry accuracy, and refusal checks."""

    def setUp(self):
        self._saved_env = os.environ.get("NARWHAL_PURE_CORE")
        native_offset_corners._reset_for_tests()

    def tearDown(self):
        if self._saved_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = self._saved_env
        native_offset_corners._reset_for_tests()

    def test_round_corner_exact_arc_on_convex_l_polyline(self):
        verts = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
        corner = (4.0, 0.0, 0.0)
        segs = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), -1.0, corner="Round", trim=True, closed=False
        )
        self.assertEqual(len(segs), 3)
        self.assertEqual(segs[0][0], "line")
        self.assertEqual(segs[1][0], "arc")
        self.assertEqual(segs[2][0], "line")
        _, start, mid, end = segs[1]
        for pt in (start, mid, end):
            self.assertLess(abs(_dist(pt, corner) - 1.0), 1e-9)
        s2 = math.sqrt(0.5)
        self.assertLess(_dist(mid, (4.0 + s2, -s2, 0.0)), 1e-12)

    def test_round_corner_closed_square_has_four_exact_arcs(self):
        sq = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0), (0.0, 4.0, 0.0)]
        segs = native_offset_corners.offset_polyline(
            sq, (0.0, 0.0, 1.0), -0.5, corner="Round", trim=True, closed=True
        )
        self.assertEqual(len(segs), 8)
        arcs = [s for s in segs if s[0] == "arc"]
        self.assertEqual(len(arcs), 4)
        for (_, start, mid, end), corner in zip(arcs, sq[1:] + [sq[0]]):
            for pt in (start, mid, end):
                self.assertLess(abs(_dist(pt, corner) - 0.5), 1e-9)

    def test_concave_corner_keeps_sharp_intersection_even_with_round_and_chamfer(self):
        verts = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
        for style in ("Round", "Chamfer"):
            segs = native_offset_corners.offset_polyline(
                verts, (0.0, 0.0, 1.0), 1.0, corner=style, trim=True, closed=False
            )
            self.assertEqual(len(segs), 2)
            self.assertEqual([s[0] for s in segs], ["line", "line"])
            self.assertLess(_dist(segs[0][2], (3.0, 1.0, 0.0)), 1e-12)
            self.assertLess(_dist(segs[1][1], (3.0, 1.0, 0.0)), 1e-12)

    def test_trim_false_preserves_untrimmed_inner_corner_endpoints(self):
        verts = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
        segs = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), 1.0, corner="Sharp", trim=False, closed=False
        )
        self.assertEqual(len(segs), 3)
        self.assertLess(_dist(segs[0][2], (4.0, 1.0, 0.0)), 1e-12)
        self.assertLess(_dist(segs[1][1], (4.0, 1.0, 0.0)), 1e-12)
        self.assertLess(_dist(segs[1][2], (3.0, 0.0, 0.0)), 1e-12)
        self.assertLess(_dist(segs[2][1], (3.0, 0.0, 0.0)), 1e-12)

    def test_sharp_corner_open_and_closed_literal_coords(self):
        verts = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
        outer = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), -1.0, corner="Sharp", trim=True, closed=False
        )
        self.assertEqual(len(outer), 2)
        self.assertEqual([s[0] for s in outer], ["line", "line"])
        self.assertLess(_dist(outer[0][1], (0.0, -1.0, 0.0)), 1e-12)
        self.assertLess(_dist(outer[0][2], (5.0, -1.0, 0.0)), 1e-12)
        self.assertLess(_dist(outer[1][1], (5.0, -1.0, 0.0)), 1e-12)
        self.assertLess(_dist(outer[1][2], (5.0, 4.0, 0.0)), 1e-12)

        sq = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0), (0.0, 4.0, 0.0)]
        sq_out = native_offset_corners.offset_polyline(
            sq, (0.0, 0.0, 1.0), -1.0, corner="Sharp", trim=True, closed=True
        )
        self.assertEqual(len(sq_out), 4)
        expected = [
            ((-1.0, -1.0, 0.0), (5.0, -1.0, 0.0)),
            ((5.0, -1.0, 0.0), (5.0, 5.0, 0.0)),
            ((5.0, 5.0, 0.0), (-1.0, 5.0, 0.0)),
            ((-1.0, 5.0, 0.0), (-1.0, -1.0, 0.0)),
        ]
        for seg, (ea, eb) in zip(sq_out, expected):
            self.assertEqual(seg[0], "line")
            self.assertLess(_dist(seg[1], ea), 1e-12)
            self.assertLess(_dist(seg[2], eb), 1e-12)

    def test_smooth_corner_produces_exact_g1_degree3_bezier(self):
        verts = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
        segs = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), -1.0, corner="Smooth", trim=True, closed=False
        )
        self.assertEqual(len(segs), 3)
        self.assertEqual(segs[1][0], "smooth_bezier")
        cps = segs[1][1]
        self.assertEqual(len(cps), 4)
        self.assertLess(_dist(cps[0], (4.0, -1.0, 0.0)), 1e-12)
        self.assertLess(_dist(cps[3], (5.0, 0.0, 0.0)), 1e-12)
        # G1 tangent check at start (+X) and end (+Y) with chord/3 handle length
        expected_handle = math.sqrt(2.0) / 3.0
        d01 = _sub(cps[1], cps[0])
        self.assertLess(_dist(_cross(d01, (1.0, 0.0, 0.0)), (0.0, 0.0, 0.0)), 1e-12)
        self.assertLess(abs(_dist(cps[1], cps[0]) - expected_handle), 1e-12)
        d23 = _sub(cps[3], cps[2])
        self.assertLess(_dist(_cross(d23, (0.0, 1.0, 0.0)), (0.0, 0.0, 0.0)), 1e-12)
        self.assertLess(abs(_dist(cps[3], cps[2]) - expected_handle), 1e-12)

    def test_cap_flat_and_round_exact_geometry(self):
        flat = native_offset_corners.offset_cap(
            (4.0, 0.0, 0.0), (4.0, 1.0, 0.0), (1.0, 0.0, 0.0), cap="Flat"
        )
        self.assertEqual(flat[0], "line")
        self.assertLess(_dist(flat[1], (4.0, 0.0, 0.0)), 1e-12)
        self.assertLess(_dist(flat[2], (4.0, 1.0, 0.0)), 1e-12)

        rnd = native_offset_corners.offset_cap(
            (4.0, 0.0, 0.0), (4.0, 1.0, 0.0), (1.0, 0.0, 0.0), cap="Round"
        )
        self.assertEqual(rnd[0], "arc")
        _, start, mid, end = rnd
        center = (4.0, 0.5, 0.0)
        for pt in (start, mid, end):
            self.assertLess(abs(_dist(pt, center) - 0.5), 1e-9)
        self.assertLess(_dist(mid, (4.5, 0.5, 0.0)), 1e-12)

    def test_loose_polyline_offsets_segments_independently(self):
        # Polyline (0,0)-(4,0)-(4,4) with d=1: (0,1)->(4,1) and (3,0)->(3,4)
        verts = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
        segs = native_offset_corners.offset_loose_polyline(
            verts, (0.0, 0.0, 1.0), 1.0, closed=False
        )
        self.assertEqual(len(segs), 2)
        self.assertEqual([s[0] for s in segs], ["line", "line"])
        self.assertLess(_dist(segs[0][1], (0.0, 1.0, 0.0)), 1e-12)
        self.assertLess(_dist(segs[0][2], (4.0, 1.0, 0.0)), 1e-12)
        self.assertLess(_dist(segs[1][1], (3.0, 0.0, 0.0)), 1e-12)
        self.assertLess(_dist(segs[1][2], (3.0, 4.0, 0.0)), 1e-12)

    def test_loose_points_offset_and_seam_closure(self):
        pts = [(0.0, 0.0, 0.0), (2.0, 0.0, 0.0), (4.0, 0.0, 0.0)]
        tans = [(1.0, 0.0, 0.0), (1.0, 0.0, 0.0), (1.0, 0.0, 0.0)]
        moved = native_offset_corners.offset_loose_points(
            pts, tans, (0.0, 0.0, 1.0), 2.0, closed=False
        )
        self.assertEqual(len(moved), 3)
        for orig, off in zip(pts, moved):
            self.assertLess(_dist(off, (orig[0], 2.0, 0.0)), 1e-12)

        # Periodic cubic closed NURBS control polygon (14 unique + 3 wrapped = 17 CVs)
        periodic = []
        periodic_tans = []
        for i in range(14):
            ang = math.tau * i / 14.0
            r = 3.0 + 0.4 * math.cos(3.0 * ang)
            periodic.append((r * math.cos(ang), r * math.sin(ang), 0.0))
            periodic_tans.append((-math.sin(ang), math.cos(ang), 0.0))
        periodic.extend(periodic[:3])
        periodic_tans.extend(periodic_tans[:3])
        moved_periodic = native_offset_corners.offset_loose_points(
            periodic, periodic_tans, (0.0, 0.0, 1.0), -0.5, closed=True
        )
        self.assertEqual(len(moved_periodic), 17)
        for i in range(3):
            self.assertEqual(moved_periodic[i], moved_periodic[14 + i])

    def test_refuses_empty_env_and_invalid_inputs_without_fallback(self):
        with self.assertRaises(ValueError):
            native_offset_corners.offset_polyline(
                [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0)], (0.0, 0.0, 1.0), 0.0, corner="Round"
            )
        with self.assertRaises(ValueError):
            native_offset_corners.offset_cap(
                (0.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 1.0, 0.0), cap="Round"
            )
        os.environ["NARWHAL_PURE_CORE"] = ""
        native_offset_corners._reset_for_tests()
        with self.assertRaises(native_offset_corners.NativeOffsetCornersError):
            native_offset_corners.available()

    def test_issue_499_l_polyline_10x10_round_and_closed_square_area_abi(self):
        verts = [(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0)]
        corner = (10.0, 0.0, 0.0)
        segs = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), -1.0, corner="Round", trim=True, closed=False
        )
        self.assertEqual([s[0] for s in segs], ["line", "arc", "line"])
        _, start, mid, end = segs[1]
        for pt in (start, mid, end):
            self.assertLess(abs(_dist(pt, corner) - 1.0), 1e-9)
        self.assertLess(_dist(segs[0][2], start), 1e-12)
        self.assertLess(_dist(end, segs[2][1]), 1e-12)
        inside_round = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), 1.0, corner="Round", trim=True, closed=False
        )
        inside_sharp = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), 1.0, corner="Sharp", trim=True, closed=False
        )
        self.assertEqual(inside_round, inside_sharp)

    def test_polycurve_line_arc_round_convex_concave_and_refusals_abi(self):
        line_arc = [
            ("line", (0.0, 0.0, 0.0), (4.0, 0.0, 0.0)),
            ("arc", (4.0, 0.0, 0.0), (5.0, 2.0, 0.0), (4.0, 4.0, 0.0)),
        ]
        # Convex outside offset (-1): [line, corner_arc@(4,0) r=1, offset_arc(r=3.5)]
        out = native_offset_corners.offset_polycurve(
            line_arc, (0.0, 0.0, 1.0), -1.0, corner="Round", trim=True, closed=False
        )
        self.assertEqual([s[0] for s in out], ["line", "arc", "arc"])
        _, cs, cm, ce = out[1]
        for pt in (cs, cm, ce):
            self.assertLess(abs(_dist(pt, (4.0, 0.0, 0.0)) - 1.0), 1e-9)
        self.assertLess(_dist(out[0][2], cs), 1e-12)
        self.assertLess(_dist(ce, out[2][1]), 1e-12)

        # Concave inside offset (+0.5): trimmed Sharp at line-circle intersection, no extra arc
        inner = native_offset_corners.offset_polycurve(
            line_arc, (0.0, 0.0, 1.0), 0.5, corner="Round", trim=True, closed=False
        )
        self.assertEqual([s[0] for s in inner], ["line", "arc"])
        expected_ix = (2.5 + math.sqrt(1.75), 0.5, 0.0)
        self.assertLess(_dist(inner[0][2], expected_ix), 1e-12)
        self.assertLess(_dist(inner[1][1], expected_ix), 1e-12)

        # Closed D-shape outside offset (-1): 4 segments (1 line + 3 arcs)
        d_shape = [
            ("line", (0.0, 4.0, 0.0), (0.0, 0.0, 0.0)),
            ("arc", (0.0, 0.0, 0.0), (2.0, 2.0, 0.0), (0.0, 4.0, 0.0)),
        ]
        d_out = native_offset_corners.offset_polycurve(
            d_shape, (0.0, 0.0, 1.0), -1.0, corner="Round", trim=True, closed=True
        )
        self.assertEqual([s[0] for s in d_out], ["line", "arc", "arc", "arc"])

        # Refusals: Smooth, Chamfer, trim=False
        for bad_style in ("Smooth", "Chamfer"):
            with self.assertRaises(ValueError):
                native_offset_corners.offset_polycurve(
                    line_arc, (0.0, 0.0, 1.0), -1.0, corner=bad_style, trim=True, closed=False
                )
        with self.assertRaises(ValueError):
            native_offset_corners.offset_polycurve(
                line_arc, (0.0, 0.0, 1.0), -1.0, corner="Round", trim=False, closed=False
            )
        with self.assertRaises(ValueError):
            native_offset_corners.offset_polycurve(
                [()], (0.0, 0.0, 1.0), -1.0, corner="Round", trim=True, closed=False
            )


class TestOffsetOutputLayerNativeAndCommand(unittest.TestCase):
    """#502: Offset OutputLayer=Current/Input via Rust DLL, BothSides, stickiness, Undo."""

    def setUp(self):
        self._saved_env = os.environ.get("NARWHAL_PURE_CORE")
        native_project._reset_for_tests()

    def tearDown(self):
        if self._saved_env is None:
            os.environ.pop("NARWHAL_PURE_CORE", None)
        else:
            os.environ["NARWHAL_PURE_CORE"] = self._saved_env
        native_project._reset_for_tests()

    def test_native_offset_output_layer_abi_and_refusals(self):
        before = native_project._native_calls
        # Input curve on layer A (1), current layer B (2)
        self.assertEqual(
            native_project.resolve_offset_output_layer(
                "Input", input_layer=1, cap_active=False, output_layer_explicit=True
            ),
            1,
        )
        self.assertIsNone(
            native_project.resolve_offset_output_layer(
                "Current", input_layer=1, cap_active=False, output_layer_explicit=True
            )
        )
        # Cap=Flat without explicit OutputLayer routes to input layer; explicit Current overrides.
        self.assertEqual(
            native_project.resolve_offset_output_layer(
                "Current", input_layer=1, cap_active=True, output_layer_explicit=False
            ),
            1,
        )
        self.assertIsNone(
            native_project.resolve_offset_output_layer(
                "Current", input_layer=1, cap_active=True, output_layer_explicit=True
            )
        )
        self.assertEqual(native_project._native_calls, before + 4)

        for bad in ("TargetObject", "LayerA", ""):
            with self.assertRaisesRegex(ValueError, "OutputLayer must be Current or Input"):
                native_project.resolve_offset_output_layer(bad, input_layer=1)
        with self.assertRaisesRegex(ValueError, "invalid OutputLayer arguments"):
            native_project.resolve_offset_output_layer("Input", input_layer=-1)

        os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_narwhal_pure_core.dll")
        native_project._reset_for_tests()
        with self.assertRaisesRegex(RuntimeError, "narwhal_pure_core_offset_output_layer_v1"):
            native_project.resolve_offset_output_layer("Input", input_layer=1)

    def test_offset_cmd_output_layer_bothsides_sticky_and_single_undo(self):
        src = (ROOT / "narwhal3d" / "commands.py").read_text(encoding="utf-8")
        tree = ast.parse(src, filename=str(ROOT / "narwhal3d" / "commands.py"))
        nodes = [
            node for node in tree.body
            if isinstance(node, ast.ClassDef) and node.name == "OffsetCmd"
        ]
        self.assertEqual(len(nodes), 1)
        mod_ast = ast.Module(body=nodes, type_ignores=[])
        ast.fix_missing_locations(mod_ast)

        class _FakeCurve:
            def __init__(self, tag, is_closed=False):
                self.tag = tag
                self.IsClosed = is_closed

        class _BaseCommand:
            records_undo = True

            def __init__(self):
                self.steps = list(type(self).steps)
                self.step_index = 0
                self.args = []
                self.opt = options_mod.defaults(self.options)
                self.pending_option = None

            def begin(self, ctx):
                return None, False

            def on_option_set(self, option, value, ctx):
                return None

            def _active_cplane(self, ctx):
                return types.SimpleNamespace(normal=(0.0, 0.0, 1.0))

            def _document_tolerance(self, ctx):
                return 1e-3

            def _last_point(self):
                return None

            def feed_option(self, text, ctx):
                m = options_mod.match(text, self.options, self.opt)
                if m.status == options_mod.SET:
                    self.opt[m.option.name] = m.value
                    res = self.on_option_set(m.option, m.value, ctx)
                    if res is not None:
                        return res
                    return f"{m.option.name}={m.value}", False
                if m.status == options_mod.INVALID:
                    return m.message, False
                if m.status == options_mod.NEEDS_VALUE:
                    self.pending_option = m.option
                    return options_mod.value_prompt(m.option), False
                return f"unexpected:{m.status}", False

        class _UndoStack:
            def __init__(self, doc):
                self._doc = doc
                self._open = None
                self.records = []

            def begin(self, name):
                if self._open is None:
                    self._open = {"name": name, "before": None}

            def capture(self, snap):
                if self._open is not None and self._open["before"] is None:
                    self._open["before"] = snap

            def end(self):
                if self._open is not None:
                    if self._open["before"] is not None:
                        self.records.append(self._open)
                    self._open = None

            def abandon(self):
                self._open = None

            def undo_one(self):
                rec = self.records.pop()
                self._doc["objects"] = [dict(o) for o in rec["before"]["objects"]]
                self._doc["layers"] = list(rec["before"]["layers"])
                self._doc["current_layer"] = rec["before"]["current_layer"]
                return rec["name"]

        doc = {
            "layers": ["Default", "A", "B"],
            "current_layer": 2,  # layer "B"
            "objects": [{"name": "CrvA", "layer": 1, "geom": _FakeCurve("input_a")}],
        }

        class _Ctx:
            def __init__(self):
                self.undo = _UndoStack(doc)

            def begin_undo(self, name):
                self.undo.begin(name)

            def end_undo(self):
                self.undo.end()

            def note_change(self, label=None):
                self.undo.capture({
                    "objects": [dict(o) for o in doc["objects"]],
                    "layers": list(doc["layers"]),
                    "current_layer": doc["current_layer"],
                })

            def selected_objects(self):
                return []

            def geom_by_name(self, name):
                for obj in doc["objects"]:
                    if obj["name"].lower() == (name or "").lower():
                        return obj["geom"]
                return None

            def add_geometry(self, geom, base_name, layer_index=None):
                self.note_change(base_name)
                resolved = doc["current_layer"] if layer_index is None else layer_index
                idx = len(doc["objects"]) + 1
                name = f"{base_name}{idx}"
                doc["objects"].append({"name": name, "layer": resolved, "geom": geom})
                return name, name

        fake_r3 = types.SimpleNamespace(Curve=_FakeCurve)
        fake_bridge = types.SimpleNamespace(
            offset_curve=lambda geom, d, **_kw: types.SimpleNamespace(
                curve=_FakeCurve(f"off_{d:g}"),
                curves=(_FakeCurve(f"off_{d:g}"),),
                exact=True,
                warning="",
            ),
            distance_to_curve=lambda _c, _p: 0.0,
        )
        ns = {
            "Command": _BaseCommand,
            "NarwhalContext": object,
            "OBJECTS": "objects",
            "DISTANCE": "distance",
            "opts": options_mod,
            "r3": fake_r3,
            "bridge": fake_bridge,
            "native_project": native_project,
            "curve_inputs": types.SimpleNamespace(
                owner_name=lambda ref: ref if isinstance(ref, str) else getattr(ref, "label", str(ref))
            ),
            "_layer_index_of": lambda _ctx, nm: next(
                (o["layer"] for o in doc["objects"] if o["name"].lower() == (nm or "").lower()),
                0,
            ),
            "parse_number": float,
            "parse_point": lambda s, *_a: tuple(float(x) for x in s.split(",")),
        }
        exec(compile(mod_ast, str(ROOT / "narwhal3d" / "commands.py"), "exec"), ns)
        OffsetCmd = ns["OffsetCmd"]

        def _run_offset(cmd, ctx):
            cmd.args = ["CrvA", 1.0]
            ctx.begin_undo(cmd.name)
            try:
                return cmd.execute(ctx)
            finally:
                ctx.end_undo()

        OffsetCmd._sticky_distance[0] = 1.0
        OffsetCmd._sticky_output_layer[0] = "Current"
        try:
            ctx = _Ctx()

            # 1. Default OutputLayer=Current -> placed on current layer "B" (index 2).
            cmd_cur = OffsetCmd()
            self.assertEqual(cmd_cur.opt["OutputLayer"], "Current")
            _, done = _run_offset(cmd_cur, ctx)
            self.assertTrue(done)
            self.assertEqual(doc["objects"][-1]["layer"], 2)

            # 2. OutputLayer=Input -> placed on input curve's layer "A" (index 1).
            cmd_in = OffsetCmd()
            msg_opt, done_opt = cmd_in.feed_option("OutputLayer=Input", ctx)
            self.assertFalse(done_opt)
            self.assertEqual(msg_opt, "OutputLayer=Input")
            _, done = _run_offset(cmd_in, ctx)
            self.assertTrue(done)
            self.assertEqual(doc["objects"][-1]["layer"], 1)

            # 3. OutputLayer is sticky across Offset invocations (including launcher deep-copies
            #    refreshed via begin()) + BothSides=Yes puts BOTH on "A" (1).
            proto = OffsetCmd()
            proto.opt["OutputLayer"] = "Current"
            cmd_sticky_both = copy.deepcopy(proto)
            cmd_sticky_both.begin(ctx)
            self.assertEqual(cmd_sticky_both.opt["OutputLayer"], "Input")
            cmd_sticky_both.feed_option("BothSides=Yes", ctx)
            count_before = len(doc["objects"])
            records_before = len(ctx.undo.records)
            _, done = _run_offset(cmd_sticky_both, ctx)
            self.assertTrue(done)
            self.assertEqual(len(doc["objects"]), count_before + 2)
            self.assertEqual([o["layer"] for o in doc["objects"][-2:]], [1, 1])
            self.assertEqual(len(ctx.undo.records), records_before + 1)

            # 4. One Undo removes BOTH BothSides results and leaves layers unchanged.
            undone_name = ctx.undo.undo_one()
            self.assertEqual(undone_name, "Offset")
            self.assertEqual(len(doc["objects"]), count_before)
            self.assertEqual(doc["layers"], ["Default", "A", "B"])
            self.assertEqual(doc["current_layer"], 2)

            # 5. Invalid OutputLayer preserves sticky "Input" without mutating document.
            bad_cmd = OffsetCmd()
            bad_msg, bad_done = bad_cmd.feed_option("OutputLayer=TargetObject", ctx)
            self.assertFalse(bad_done)
            self.assertIn("Current, Input", bad_msg)
            self.assertEqual(bad_cmd.opt["OutputLayer"], "Input")
            opt_ol = next(o for o in bad_cmd.options if o.name == "OutputLayer")
            bad_hook_msg, bad_hook_done = bad_cmd.on_option_set(opt_ol, "TargetObject", ctx)
            self.assertFalse(bad_hook_done)
            self.assertIn("Current or Input", bad_hook_msg)
            self.assertEqual(bad_cmd.opt["OutputLayer"], "Input")
            self.assertEqual(OffsetCmd().opt["OutputLayer"], "Input")

            # 6. Switching back to OutputLayer=Current sticks and puts BothSides results on "B" (2).
            cmd_back = OffsetCmd()
            cmd_back.feed_option("OutputLayer=Current", ctx)
            cmd_back.feed_option("BothSides=Yes", ctx)
            _, done = _run_offset(cmd_back, ctx)
            self.assertTrue(done)
            self.assertEqual([o["layer"] for o in doc["objects"][-2:]], [2, 2])
            self.assertEqual(OffsetCmd().opt["OutputLayer"], "Current")

            # 7. Missing DLL fails closed without modifying document.
            os.environ["NARWHAL_PURE_CORE"] = str(ROOT / "nonexistent_narwhal_pure_core.dll")
            native_project._reset_for_tests()
            objs_before = len(doc["objects"])
            fail_cmd = OffsetCmd()
            fail_msg, fail_done = _run_offset(fail_cmd, ctx)
            self.assertTrue(fail_done)
            self.assertIn("narwhal_pure_core_offset_output_layer_v1", fail_msg)
            self.assertEqual(len(doc["objects"]), objs_before)
        finally:
            OffsetCmd._sticky_distance[0] = 1.0
            OffsetCmd._sticky_output_layer[0] = "Current"


@unittest.skipUnless(HAS_RHINO3DM, "rhino3dm not installed on this host")
class TestOffsetOptionsRhino3dm(unittest.TestCase):
    """End-to-end offset.py, bridge.py, and OffsetCmd verification."""

    @classmethod
    def setUpClass(cls):
        cls.offset = _load("narwhal3d.offset", "narwhal3d/offset.py")
        cls.cplane = _load("narwhal3d.cplane", "narwhal3d/cplane.py")
        cls.bridge = _load("narwhal3d.bridge", "narwhal3d/bridge.py")
        cls.model = _load("narwhal3d.model", "narwhal3d/model.py")
        _load("narwhal3d.options", "narwhal3d/options.py")
        cls.commands = _load("narwhal3d.commands", "narwhal3d/commands.py")

    def test_round_corner_polyline_arc_radius_within_1e9(self):
        pl = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        ])
        res = self.offset.curve_offset(pl, -1.0, corner="Round")
        self.assertIsNotNone(res.curve)
        self.assertTrue(res.exact)
        self.assertIsInstance(res.curve, r3.PolyCurve)
        self.assertEqual(res.curve.SegmentCount, 3)
        arc_seg = res.curve.SegmentCurve(1)
        corner = (4.0, 0.0, 0.0)
        dom = arc_seg.Domain
        for i in range(17):
            t = dom.T0 + (dom.T1 - dom.T0) * i / 16.0
            p = arc_seg.PointAt(t)
            self.assertLess(abs(_dist((p.X, p.Y, p.Z), corner) - 1.0), 1e-9)

    def test_sharp_corner_polyline_routed_through_rust_literal_coords(self):
        pl = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        ])
        before = native_offset_corners._native_calls
        res = self.offset.curve_offset(pl, -1.0, corner="Sharp")
        self.assertGreater(native_offset_corners._native_calls, before)
        self.assertIsNotNone(res.curve)
        self.assertTrue(res.exact)
        self.assertIsInstance(res.curve, r3.PolylineCurve)
        self.assertEqual(res.curve.PointCount, 3)
        expected = [(0.0, -1.0, 0.0), (5.0, -1.0, 0.0), (5.0, 4.0, 0.0)]
        for i, exp in enumerate(expected):
            p = res.curve.Point(i)
            self.assertLess(_dist((p.X, p.Y, p.Z), exp), 1e-12)

    def test_smooth_corner_polyline_exact_degree3_span(self):
        pl = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        ])
        res = self.offset.curve_offset(pl, -1.0, corner="Smooth")
        self.assertIsNotNone(res.curve)
        self.assertTrue(res.exact)
        self.assertEqual(res.curve.SegmentCount, 3)
        blend = res.curve.SegmentCurve(1)
        self.assertEqual(blend.Degree, 3)
        self.assertEqual(len(blend.Points), 4)

    def test_issue_499_l_polyline_and_closed_square_round_exact(self):
        def _tan_angle(t0, t1):
            a = (t0.X, t0.Y, t0.Z)
            b = (t1.X, t1.Y, t1.Z)
            c = _cross(a, b)
            cn = math.sqrt(c[0] * c[0] + c[1] * c[1] + c[2] * c[2])
            dp = a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
            return math.atan2(cn, dp)

        pl = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(10.0, 0.0, 0.0),
            r3.Point3d(10.0, 10.0, 0.0),
        ])
        res = self.offset.curve_offset(pl, -1.0, corner="Round")
        self.assertIsNotNone(res.curve)
        self.assertTrue(res.exact)
        self.assertIsInstance(res.curve, r3.PolyCurve)
        self.assertEqual(res.curve.SegmentCount, 3)
        l0 = res.curve.SegmentCurve(0)
        arc_seg = res.curve.SegmentCurve(1)
        l1 = res.curve.SegmentCurve(2)
        self.assertTrue(l0.IsLinear())
        self.assertTrue(l1.IsLinear())
        self.assertEqual(arc_seg.Degree, 2)
        self.assertTrue(arc_seg.IsRational)
        arc = arc_seg.TryGetArc()
        self.assertIsNotNone(arc)
        self.assertLess(_dist((arc.Center.X, arc.Center.Y, arc.Center.Z), (10.0, 0.0, 0.0)), 1e-9)
        self.assertLess(abs(float(arc.Radius) - 1.0), 1e-9)
        self.assertLess(abs(float(arc.AngleRadians) - math.pi / 2.0), 1e-9)
        self.assertLess(_tan_angle(l0.TangentAtEnd, arc_seg.TangentAtStart), 1e-9)
        self.assertLess(_tan_angle(arc_seg.TangentAtEnd, l1.TangentAtStart), 1e-9)

        # Inside offset matches Sharp exactly (no arc).
        in_round = self.offset.curve_offset(pl, 1.0, corner="Round")
        in_sharp = self.offset.curve_offset(pl, 1.0, corner="Sharp")
        self.assertIsInstance(in_round.curve, r3.PolylineCurve)
        self.assertEqual(in_round.curve.PointCount, in_sharp.curve.PointCount)
        for i in range(in_round.curve.PointCount):
            pr = in_round.curve.Point(i)
            ps = in_sharp.curve.Point(i)
            self.assertLess(_dist((pr.X, pr.Y, pr.Z), (ps.X, ps.Y, ps.Z)), 1e-12)

        # Closed 10x10 square outside offset: 4 arcs, closed, exact area 100 + 4*10*1 + pi.
        sq = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(10.0, 0.0, 0.0),
            r3.Point3d(10.0, 10.0, 0.0),
            r3.Point3d(0.0, 10.0, 0.0),
            r3.Point3d(0.0, 0.0, 0.0),
        ])
        sq_res = self.offset.curve_offset(sq, -1.0, corner="Round")
        self.assertIsNotNone(sq_res.curve)
        self.assertTrue(sq_res.curve.IsClosed)
        self.assertEqual(sq_res.curve.SegmentCount, 8)
        arc_count = 0
        signed_area = 0.0
        for i in range(sq_res.curve.SegmentCount):
            seg = sq_res.curve.SegmentCurve(i)
            p0 = seg.PointAtStart
            p1 = seg.PointAtEnd
            signed_area += 0.5 * (p0.X * p1.Y - p0.Y * p1.X)
            a = seg.TryGetArc()
            if a is not None:
                arc_count += 1
                r = float(a.Radius)
                ang = float(a.AngleRadians)
                signed_area += 0.5 * r * r * (ang - math.sin(ang))
        self.assertEqual(arc_count, 4)
        self.assertLess(abs(abs(signed_area) - (100.0 + 40.0 + math.pi)), 1e-9)

    def test_round_on_joined_line_arc_polycurve_and_refusals(self):
        pc = r3.PolyCurve()
        pc.Append(r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(4.0, 0.0, 0.0)))
        arc = r3.Arc(
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(5.0, 2.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        )
        pc.Append(r3.NurbsCurve.CreateFromArc(arc))

        # Corner=Round outside (-1): exact [Line, CornerArc@(4,0) r=1, OffsetArc(r=3.5)] with G1.
        out = self.offset.curve_offset(pc, -1.0, corner="Round")
        self.assertIsNotNone(out.curve)
        self.assertTrue(out.exact)
        self.assertIsInstance(out.curve, r3.PolyCurve)
        self.assertEqual(out.curve.SegmentCount, 3)
        corner_seg = out.curve.SegmentCurve(1)
        self.assertEqual(corner_seg.Degree, 2)
        self.assertTrue(corner_seg.IsRational)
        corner_arc = corner_seg.TryGetArc()
        self.assertIsNotNone(corner_arc)
        self.assertLess(_dist((corner_arc.Center.X, corner_arc.Center.Y, corner_arc.Center.Z), (4.0, 0.0, 0.0)), 1e-9)
        self.assertLess(abs(float(corner_arc.Radius) - 1.0), 1e-9)
        # The source arc through (4,0),(5,2),(4,4) is centre (2.5,2) radius 2.5, so its
        # outside offset is the concentric TRUE arc of radius 3.5 -- not a sampled fit.
        line_seg, off_seg = out.curve.SegmentCurve(0), out.curve.SegmentCurve(2)
        off_arc = off_seg.TryGetArc()
        self.assertIsNotNone(off_arc)
        self.assertTrue(off_seg.IsRational)
        self.assertLess(_dist((off_arc.Center.X, off_arc.Center.Y, off_arc.Center.Z), (2.5, 2.0, 0.0)), 1e-9)
        self.assertLess(abs(float(off_arc.Radius) - 3.5), 1e-9)
        self.assertLess(abs(float(off_arc.AngleRadians) - float(arc.AngleRadians)), 1e-9)
        for t0, t1 in ((line_seg.TangentAtEnd, corner_seg.TangentAtStart),
                       (corner_seg.TangentAtEnd, off_seg.TangentAtStart)):
            a, b = (t0.X, t0.Y, t0.Z), (t1.X, t1.Y, t1.Z)
            c = _cross(a, b)
            self.assertLess(math.atan2(math.sqrt(sum(x * x for x in c)),
                                       sum(x * y for x, y in zip(a, b))), 1e-9)

        # Corner=Round inside (+0.5): concave corner trimmed Sharp, no extra arc.
        inner = self.offset.curve_offset(pc, 0.5, corner="Round")
        self.assertIsNotNone(inner.curve)
        self.assertTrue(inner.exact)
        self.assertEqual(inner.curve.SegmentCount, 2)
        inner_arc = inner.curve.SegmentCurve(1).TryGetArc()
        self.assertIsNotNone(inner_arc)
        self.assertLess(_dist((inner_arc.Center.X, inner_arc.Center.Y, inner_arc.Center.Z), (2.5, 2.0, 0.0)), 1e-9)
        self.assertLess(abs(float(inner_arc.Radius) - 2.0), 1e-9)

        # Smooth and Chamfer remain refused on line/arc polycurves; Round refused on free-form NURBS.
        for style in ("Smooth", "Chamfer"):
            for dist in (1.0, -1.0):
                res = self.offset.curve_offset(pc, dist, corner=style)
                self.assertIsNone(res.curve)
                self.assertIn(style, res.warning)
                self.assertIn("not implemented yet", res.warning)
        nurbs = r3.NurbsCurve.CreateControlPointCurve(
            [
                r3.Point3d(0.0, 0.0, 0.0),
                r3.Point3d(1.0, 2.0, 0.0),
                r3.Point3d(3.0, 2.0, 0.0),
                r3.Point3d(4.0, 0.0, 0.0),
            ],
            3,
        )
        nurbs_refused = self.offset.curve_offset(nurbs, 0.5, corner="Round")
        self.assertIsNone(nurbs_refused.curve)
        self.assertIn("Round", nurbs_refused.warning)
        self.assertIn("not implemented yet", nurbs_refused.warning)

    def test_trim_no_refused_by_name_on_line_arc_polycurve(self):
        pc = r3.PolyCurve()
        pc.Append(r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(4.0, 0.0, 0.0)))
        arc = r3.Arc(
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(4.6, 2.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        )
        pc.Append(r3.NurbsCurve.CreateFromArc(arc))
        for dist in (1.0, -1.0):
            res = self.offset.curve_offset(pc, dist, corner="Sharp", trim=False)
            self.assertIsNone(res.curve)
            self.assertIn("Trim=No", res.warning)
            self.assertIn("not implemented yet", res.warning)

    def test_loose_polyline_breaks_at_corner_with_parallel_segments(self):
        pl = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        ])
        res = self.offset.curve_offset(pl, 1.0, loose=True)
        self.assertIsNotNone(res.curve)
        self.assertTrue(res.exact)
        self.assertEqual(len(res.curves), 2)
        s0, s1 = res.curves
        self.assertLess(_dist((s0.PointAtStart.X, s0.PointAtStart.Y, s0.PointAtStart.Z), (0.0, 1.0, 0.0)), 1e-12)
        self.assertLess(_dist((s0.PointAtEnd.X, s0.PointAtEnd.Y, s0.PointAtEnd.Z), (4.0, 1.0, 0.0)), 1e-12)
        self.assertLess(_dist((s1.PointAtStart.X, s1.PointAtStart.Y, s1.PointAtStart.Z), (3.0, 0.0, 0.0)), 1e-12)
        self.assertLess(_dist((s1.PointAtEnd.X, s1.PointAtEnd.Y, s1.PointAtEnd.Z), (3.0, 4.0, 0.0)), 1e-12)

    def test_cap_flat_and_round_on_open_line_and_refusal_on_closed(self):
        line = r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(4.0, 0.0, 0.0))
        flat = self.offset.curve_offset(line, 1.0, cap="Flat")
        self.assertIsNotNone(flat.curve)
        self.assertTrue(flat.curve.IsClosed)
        self.assertEqual(flat.curve.SegmentCount, 4)
        self.assertTrue(flat.curve.SegmentCurve(1).IsLinear())
        self.assertTrue(flat.curve.SegmentCurve(3).IsLinear())

        rnd = self.offset.curve_offset(line, 1.0, cap="Round")
        self.assertIsNotNone(rnd.curve)
        self.assertTrue(rnd.curve.IsClosed)
        self.assertEqual(rnd.curve.SegmentCount, 4)
        self.assertIsNotNone(rnd.curve.SegmentCurve(1).TryGetArc())
        self.assertIsNotNone(rnd.curve.SegmentCurve(3).TryGetArc())

        circ = r3.NurbsCurve.CreateFromCircle(r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 2.0))
        refused = self.offset.curve_offset(circ, 1.0, cap="Flat")
        self.assertIsNone(refused.curve)
        self.assertIn("Cap", refused.warning)

    def test_loose_preserves_degree_and_control_point_count(self):
        nurbs = r3.NurbsCurve.CreateControlPointCurve(
            [
                r3.Point3d(0.0, 0.0, 0.0),
                r3.Point3d(1.0, 2.0, 0.0),
                r3.Point3d(3.0, 2.0, 0.0),
                r3.Point3d(4.0, 0.0, 0.0),
            ],
            3,
        )
        res = self.offset.curve_offset(nurbs, 0.5, loose=True)
        self.assertIsNotNone(res.curve)
        self.assertEqual(res.curve.Degree, nurbs.Degree)
        self.assertEqual(len(res.curve.Points), len(nurbs.Points))

        pts = [
            r3.Point3d(
                (3.0 + 0.4 * math.cos(3.0 * math.tau * i / 14.0)) * math.cos(math.tau * i / 14.0),
                (3.0 + 0.4 * math.cos(3.0 * math.tau * i / 14.0)) * math.sin(math.tau * i / 14.0),
                0.0,
            )
            for i in range(14)
        ]
        periodic = r3.NurbsCurve.Create(True, 3, pts)
        pres = self.offset.curve_offset(periodic, -0.5, loose=True)
        self.assertIsNotNone(pres.curve)
        self.assertTrue(pres.curve.IsClosed)
        self.assertEqual(len(pres.curve.Points), len(periodic.Points))

    def test_offset_cmd_trim_default_output_layer_and_trim_no_refusal(self):
        self.commands.OffsetCmd._sticky_output_layer[0] = "Current"
        try:
            self._run_offset_cmd_trim_default_output_layer_and_trim_no_refusal()
        finally:
            self.commands.OffsetCmd._sticky_output_layer[0] = "Current"

    def _run_offset_cmd_trim_default_output_layer_and_trim_no_refusal(self):
        class _Ctx:
            def __init__(self, mdl):
                self.model = mdl
                self.added = []
                self.added_layers = []
                self.selected = []

            def add(self, geom, name, layer_index=0):
                self.model.add_object(geom, name, layer_index)

            def add_geometry(self, geom, base_name, layer_index=None):
                self.added.append(geom)
                self.added_layers.append(layer_index)
                name = f"{base_name}{len(self.added)}"
                self.model.add_object(geom, name, 0 if layer_index is None else layer_index)
                return name, name

            def geom_by_name(self, name):
                for f in self.model.file.Objects:
                    if (f.Attributes.Name or "").lower() == (name or "").lower():
                        return f.Geometry
                return None

            def selected_objects(self):
                return self.selected

            def active_cplane(self):
                return None

            def note_change(self, label=None):
                pass

        mdl = self.model.NarwhalModel()
        layer2 = r3.Layer()
        layer2.Name = "InputLayer"
        idx2 = mdl.file.Layers.Add(layer2)
        ctx = _Ctx(mdl)
        ctx.add(r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(4.0, 0.0, 0.0)), "Crv1", idx2)

        # 1. Cap=Flat without explicit OutputLayer goes on input object's layer;
        #    Trim defaults to True (Yes); "Crv1" selects the curve without toggling Loose.
        cmd = self.commands.OffsetCmd()
        self.assertTrue(cmd.opt.get("Trim"))
        msg, done = cmd.feed("Crv1", ctx)
        self.assertFalse(done)
        self.assertFalse(cmd.opt.get("Loose"))
        msg, done = cmd.feed("Cap=Flat", ctx)
        self.assertFalse(done)
        msg, done = cmd.feed("2,1,0", ctx)
        self.assertTrue(done)
        self.assertEqual(ctx.added_layers, [idx2])
        self.assertTrue(ctx.added[0].IsClosed)

        # 2. Default Trim=Yes trims the concave corner of (0,0)-(4,0)-(4,4) +1 to (0,1),(3,1),(3,4).
        l_poly = r3.PolylineCurve([
            r3.Point3d(0.0, 0.0, 0.0),
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        ])
        ctx.add(l_poly, "LPoly", 0)
        cmd_trim = self.commands.OffsetCmd()
        self.assertTrue(cmd_trim.opt.get("Trim"))
        cmd_trim.feed("LPoly", ctx)
        _, done_trim = cmd_trim.feed("2,2,0", ctx)
        self.assertTrue(done_trim)
        trimmed = ctx.added[-1]
        self.assertIsInstance(trimmed, r3.PolylineCurve)
        self.assertEqual(trimmed.PointCount, 3)
        for i, exp in enumerate([(0.0, 1.0, 0.0), (3.0, 1.0, 0.0), (3.0, 4.0, 0.0)]):
            p = trimmed.Point(i)
            self.assertLess(_dist((p.X, p.Y, p.Z), exp), 1e-12)

        # 3. Explicit OutputLayer=Current overrides Cap's default input-layer placement.
        cmd2 = self.commands.OffsetCmd()
        cmd2.feed("Crv1", ctx)
        cmd2.feed("OutputLayer=Current", ctx)
        cmd2.feed("Cap=Round", ctx)
        _, done2 = cmd2.feed("2,1,0", ctx)
        self.assertTrue(done2)
        self.assertEqual(ctx.added_layers[-1], None)
        self.assertTrue(ctx.added[-1].IsClosed)

        # 4. OutputLayer=Input without Cap places result on input object's layer.
        cmd3 = self.commands.OffsetCmd()
        cmd3.feed("Crv1", ctx)
        cmd3.feed("OutputLayer=Input", ctx)
        _, done3 = cmd3.feed("2,1,0", ctx)
        self.assertTrue(done3)
        self.assertEqual(ctx.added_layers[-1], idx2)

        # 5. Trim=No on a non-polyline PolyCurve is refused by name with zero document change.
        pc = r3.PolyCurve()
        pc.Append(r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(4.0, 0.0, 0.0)))
        pc.Append(r3.NurbsCurve.CreateFromArc(r3.Arc(
            r3.Point3d(4.0, 0.0, 0.0),
            r3.Point3d(4.6, 2.0, 0.0),
            r3.Point3d(4.0, 4.0, 0.0),
        )))
        ctx.add(pc, "LineArc", 0)
        added_before = len(ctx.added)
        objects_before = len(mdl.file.Objects)
        cmd_refuse = self.commands.OffsetCmd()
        cmd_refuse.feed("LineArc", ctx)
        cmd_refuse.feed("Trim=No", ctx)
        self.assertFalse(cmd_refuse.opt.get("Trim"))
        msg_refuse, done_refuse = cmd_refuse.feed("2,2,0", ctx)
        self.assertTrue(done_refuse)
        self.assertIn("Trim=No", msg_refuse)
        self.assertIn("not implemented yet", msg_refuse)
        self.assertEqual(len(ctx.added), added_before)
        self.assertEqual(len(mdl.file.Objects), objects_before)

    def test_offset_cmd_output_layer_both_sides_sticky_and_undo(self):
        undo_mod = _load("narwhal3d.undo", "narwhal3d/undo.py")
        mdl = self.model.NarwhalModel()
        layer_a = r3.Layer()
        layer_a.Name = "A"
        idx_a = mdl.file.Layers.Add(layer_a)
        layer_b = r3.Layer()
        layer_b.Name = "B"
        idx_b = mdl.file.Layers.Add(layer_b)
        mdl.set_current_layer(idx_b)
        mdl.add_object(
            r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(4.0, 0.0, 0.0)),
            "CrvA",
            idx_a,
        )

        class _UndoCtx:
            def __init__(self, m):
                self.model = m
                self.undo = undo_mod.UndoStack()
                self.counter = 0

            def begin_undo(self, name):
                self.undo.begin(name)

            def end_undo(self):
                self.undo.end()

            def note_change(self, label=None):
                if self.undo.recording and not self.undo.captured:
                    self.undo.capture(self.model.snapshot())

            def add_geometry(self, geom, base_name, layer_index=None):
                self.note_change(base_name)
                self.counter += 1
                name = f"{base_name}{self.counter}"
                resolved = self.model.current_layer_index if layer_index is None else layer_index
                self.model.add_object(geom, name, resolved)
                return name, name

            def geom_by_name(self, name):
                for f in self.model.file.Objects:
                    if (f.Attributes.Name or "").lower() == (name or "").lower():
                        return f.Geometry
                return None

            def selected_objects(self):
                return []

            def active_cplane(self):
                return None

        ctx = _UndoCtx(mdl)
        self.commands.OffsetCmd._sticky_output_layer[0] = "Current"
        try:
            # OutputLayer=Input places result on layer "A" (idx_a).
            cmd_in = self.commands.OffsetCmd()
            cmd_in.feed("CrvA", ctx)
            cmd_in.feed("OutputLayer=Input", ctx)
            _, done = cmd_in.feed("2,1,0", ctx)
            self.assertTrue(done)
            self.assertEqual(mdl.file.Objects[-1].Attributes.LayerIndex, idx_a)

            # Sticky OutputLayer=Input + BothSides=Yes places BOTH results on "A" (idx_a).
            cmd_both = self.commands.OffsetCmd()
            self.assertEqual(cmd_both.opt.get("OutputLayer"), "Input")
            cmd_both.feed("CrvA", ctx)
            cmd_both.feed("BothSides=Yes", ctx)
            before_count = len(mdl.file.Objects)
            _, done = cmd_both.feed("2,1,0", ctx)
            self.assertTrue(done)
            self.assertEqual(len(mdl.file.Objects), before_count + 2)
            self.assertEqual(
                [mdl.file.Objects[-2].Attributes.LayerIndex, mdl.file.Objects[-1].Attributes.LayerIndex],
                [idx_a, idx_a],
            )

            # One Undo removes BOTH results and leaves layers unchanged.
            ctx.undo.undo(mdl.snapshot(), restore=mdl.restore)
            self.assertEqual(len(mdl.file.Objects), before_count)
            self.assertEqual(mdl.current_layer_index, idx_b)
            self.assertEqual(mdl.file.Layers.CurrentLayerIndex, idx_b)

            # OutputLayer=Current places result on current layer "B" (idx_b) and sticks.
            cmd_cur = self.commands.OffsetCmd()
            cmd_cur.feed("CrvA", ctx)
            cmd_cur.feed("OutputLayer=Current", ctx)
            _, done = cmd_cur.feed("2,1,0", ctx)
            self.assertTrue(done)
            self.assertEqual(mdl.file.Objects[-1].Attributes.LayerIndex, idx_b)
            self.assertEqual(self.commands.OffsetCmd().opt.get("OutputLayer"), "Current")
        finally:
            self.commands.OffsetCmd._sticky_output_layer[0] = "Current"


if __name__ == "__main__":
    unittest.main(verbosity=2)
