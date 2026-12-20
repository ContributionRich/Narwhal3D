"""Focused tests for Split/Trim cut-parameter policy in Rust (`curvex_cut_policy.rs`).

Runs on both Windows (native DLL ABI + AST retirement checks) and Linux CI
(full ``rhino3dm`` Split/Trim end-to-end checks). Detailed unit/FFI soundness
tests live in ``native/pure_core/src/curvex_cut_policy.rs``.
"""
from __future__ import annotations

import ast
from contextlib import contextmanager
import importlib
import math
import os
from pathlib import Path
import struct
import sys
import types
import unittest
from unittest.mock import patch
import zlib

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

try:
    import rhino3dm as _real_r3
    _HAVE_RHINO3DM = True
except ImportError:
    _real_r3 = None
    _HAVE_RHINO3DM = False


def _default_native_lib():
    if os.environ.get("NARWHAL_PURE_CORE"):
        return Path(os.environ["NARWHAL_PURE_CORE"])
    if sys.platform == "win32":
        name = "narwhal_pure_core.dll"
    else:
        name = "libnarwhal_pure_core.so"
    for candidate in (
        ROOT / "narwhal3d" / "native" / name,
        ROOT / "native" / "pure_core" / "target" / "release" / name,
        ROOT / "native" / "pure_core" / "target" / "x86_64-unknown-linux-gnu" / "release" / name,
    ):
        if candidate.is_file():
            return candidate
    return None


def _ensure_native_env():
    if "NARWHAL_PURE_CORE" not in os.environ:
        found = _default_native_lib()
        if found is not None:
            os.environ["NARWHAL_PURE_CORE"] = str(found)


@contextmanager
def _isolated_narwhal_modules():
    """Import narwhal3d submodules without leaking sys.modules or package state."""
    saved_modules = dict(sys.modules)
    existing_pkg = sys.modules.get("narwhal3d")
    saved_pkg_dict = dict(existing_pkg.__dict__) if existing_pkg is not None else None
    try:
        pkg = types.ModuleType("narwhal3d")
        pkg.__path__ = [str(ROOT / "narwhal3d")]
        sys.modules["narwhal3d"] = pkg
        yield pkg
    finally:
        for key in list(sys.modules):
            if key not in saved_modules:
                sys.modules.pop(key, None)
        for key, value in saved_modules.items():
            sys.modules[key] = value
        if existing_pkg is not None and saved_pkg_dict is not None:
            existing_pkg.__dict__.clear()
            existing_pkg.__dict__.update(saved_pkg_dict)


_LINE_UUID = bytes.fromhex("dbd4d74e47e9d311bfe50010830122f0")
_NURBS_UUID = bytes.fromhex("ddd4d74e47e9d311bfe50010830122f0")
_POLYLINE_UUID = bytes.fromhex("e6d4d74e47e9d311bfe50010830122f0")
_POLYCURVE_UUID = bytes.fromhex("e0d4d74e47e9d311bfe50010830122f0")
# `ArcCurve.CreateFromArc(Arc((0,0,0), (1,1,0), (2,0,0))).Encode()`, rhino3dm 8.35.0.
_ARC_SEMICIRCLE_RECORD = bytes.fromhex(
    "fa7f02003101000000000000fbff020014000000000000002a"
    "be33cfb409d411bffb0010830122f0961cce81fcff0200f900"
    "00000000000010000000000000f03f00000000000000000000"
    "000000000080000000000000f0bf0000000000000000000000"
    "00000000000000000000000000000000000000f03f00000000"
    "00000000000000000000000000000000000000000000000000"
    "00f0bf00000000000000000000000000000000000000000000"
    "f0bf0000000000000080000000000000f03f00000000000000"
    "0000000000000000000000000000000000ffffffffffffef3f"
    "000000000000f03f0000000000000000000000000000004007"
    "5c143326a6a13c00000000000000000000000000000000182d"
    "4454fb2109400000000000000000182d4454fb210940030000"
    "00a34137b9ff7f02800000000000000000"
)


def _chunk(tcode: int, body: bytes, with_crc: bool = True) -> bytes:
    crc = struct.pack("<I", zlib.crc32(body) & 0xFFFFFFFF) if with_crc else b""
    return struct.pack("<Iq", tcode, len(body) + len(crc)) + body + crc


def _object_record(uuid_bytes: bytes, payload: bytes) -> bytes:
    inner = _chunk(0x0002_FFFB, uuid_bytes) + _chunk(0x0002_FFFC, payload) + struct.pack("<Iq", 0x8002_7FFF, 0)
    return _chunk(0x0002_7FFA, inner, with_crc=False)


def _line_record(a: tuple[float, float, float], b: tuple[float, float, float], t0: float = 0.0, t1: float = 1.0) -> bytes:
    payload = b"\x10" + struct.pack("<8di", *a, *b, t0, t1, 3)
    return _object_record(_LINE_UUID, payload)


def _nurbs_record(order: int, knots: list[float], cvs: list[tuple[float, float, float]]) -> bytes:
    payload = (
        b"\x10"
        + struct.pack("<6i6d", 3, 0, order, len(cvs), 0, 0, 1.0, 0.0, 0.0, -1.0, 0.0, 0.0)
        + struct.pack("<i", len(knots))
        + struct.pack(f"<{len(knots)}d", *knots)
        + struct.pack("<i", len(cvs))
        + struct.pack(f"<{3 * len(cvs)}d", *(coord for pt in cvs for coord in pt))
    )
    return _object_record(_NURBS_UUID, payload)


def _polyline_record(points: list[tuple[float, float, float]], params: list[float]) -> bytes:
    payload = (
        b"\x10"
        + struct.pack("<i", len(points))
        + struct.pack(f"<{3 * len(points)}d", *(coord for pt in points for coord in pt))
        + struct.pack("<i", len(params))
        + struct.pack(f"<{len(params)}d", *params)
        + struct.pack("<i", 3)
    )
    return _object_record(_POLYLINE_UUID, payload)


def _polycurve_record(params: list[float], segments: list[bytes]) -> bytes:
    direct = (
        b"\x10"
        + struct.pack("<i8x6d", len(segments), 1.0, 0.0, 0.0, -1.0, 0.0, 0.0)
        + struct.pack("<i", len(params))
        + struct.pack(f"<{len(params)}d", *params)
    )
    crc = struct.pack("<I", zlib.crc32(direct) & 0xFFFFFFFF)
    body = direct + b"".join(segments) + crc
    inner = _chunk(0x0002_FFFB, _POLYCURVE_UUID) + struct.pack("<Iq", 0x0002_FFFC, len(body)) + body + struct.pack("<Iq", 0x8002_7FFF, 0)
    return _chunk(0x0002_7FFA, inner, with_crc=False)


class NativeCutPolicyTests(unittest.TestCase):
    """DLL ABI, policy behavior, missing-library error, and AST retirement checks."""

    @classmethod
    def setUpClass(cls):
        _ensure_native_env()
        with _isolated_narwhal_modules():
            cls.ncp = importlib.import_module("narwhal3d.native_cut_policy")
            cls.ncp._reset_for_tests()

    def setUp(self):
        self.ncp._reset_for_tests()

    def test_missing_library_is_named_error_no_fallback(self):
        self.assertTrue(self.ncp.available())
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": ""}):
            self.ncp._reset_for_tests()
            self.assertFalse(self.ncp.available())
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.plan_splits(0.0, 10.0, False, True, [2.0, 6.0])
        with patch.dict(os.environ, {"NARWHAL_PURE_CORE": str(ROOT / "missing_pure_core.bin")}):
            self.ncp._reset_for_tests()
            self.assertFalse(self.ncp.available())
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.snap_to_cutter_ends(0.0, 8.0, 1e-6, [6.000000108], [(6.0, 0.0)])
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.overlap_cut_params(0.0, math.tau, 1e-6, 0.21, 0.99, 120, [], [(0.2, 0.0), (1.0, 0.0)])
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.trim_select([2.0, 0.1, 3.0])
            with self.assertRaises(self.ncp.NativeCutPolicyError):
                self.ncp.extend_line_cutter_record_hits(
                    _line_record((-5, 5, 0), (5, 5, 0)),
                    _line_record((0, -1, 0), (0, 1, 0)),
                    True,
                )

    def test_report_146_corner_snap_to_exact_6(self):
        # Report #146: grazing solver hit at 6.000000108 on [0, 8] snaps to exact 6.0
        snapped = self.ncp.snap_to_cutter_ends(
            0.0, 8.0, 1e-6, [2.5, 6.000000108, 7.25], [(6.0, 0.0), (5.0, 0.0)]
        )
        self.assertEqual(snapped, [2.5, 6.0, 7.25])

    def test_partial_overlap_departures(self):
        cuts = self.ncp.overlap_cut_params(
            0.0,
            math.tau,
            1e-6,
            0.21,
            0.99,
            120,
            [0.6, 3.5],
            [(0.2, 1e-15), (1.0, 1e-15)],
        )
        self.assertEqual(cuts, [3.5, 0.2, 1.0])

    def test_dedupe_end_filtering_and_closed_curve_opening(self):
        # Collapse within (t1 - t0) * 1e-7, ignore curve ends within 1e-9, open closed curve.
        cuts, rejoin = self.ncp.plan_splits(
            0.0, 10.0, True, True, [0.0 + 5e-10, 3.0 + 4e-7, 3.0, 10.0 - 5e-10]
        )
        self.assertEqual(cuts, [3.0])
        self.assertFalse(rejoin)  # 0.0 + 5e-10 is within seam_eps = 1e-6

        cuts2, rejoin2 = self.ncp.plan_splits(
            0.0, 10.0, True, True, [3.0 + 4e-7, 3.0, 7.0]
        )
        self.assertEqual(cuts2, [3.0, 7.0])
        self.assertTrue(rejoin2)

        # Open non-dedupe (split_curve_at) keeps 4.0 + 8.85e-8 while ignoring 0.0
        raw_cuts, raw_rejoin = self.ncp.plan_splits(
            0.0, 8.0, False, False, [0.0, 4.0 + 8.85e-8, 5.5, 8.0]
        )
        self.assertEqual(raw_cuts, [4.0 + 8.85e-8, 5.5])
        self.assertFalse(raw_rejoin)

    def test_trim_select_and_invalid_refusals(self):
        drop_idx, kept = self.ncp.trim_select([4.0, 0.05, 1.5, 0.05])
        self.assertEqual(drop_idx, 1)
        self.assertEqual(kept, [0, 2, 3])

        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.plan_splits(5.0, 5.0, False, True, [5.0])
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.plan_splits(0.0, 10.0, False, True, [float("nan")])
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.trim_select([])
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.trim_select([-1.0, 0.5])

    def test_python_twins_retired_in_intersect(self):
        source = (ROOT / "narwhal3d" / "intersect.py").read_text(encoding="utf-8")
        tree = ast.parse(source)
        top_defs = {
            node.name
            for node in tree.body
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
        }
        for retired in ("_overlap_cut_params", "_snap_to_cutter_ends", "_departure", "_dedupe_params"):
            self.assertNotIn(retired, top_defs)
        for kept in ("split_curve_at", "split_curve_by", "split_curve_at_params", "trim_curve_by"):
            self.assertIn(kept, top_defs)
        self.assertIn("_native_cut_policy", source)

    def test_issue_455_extend_cutting_lines_live_dll_acceptance(self):
        target = _line_record((-5.0, 5.0, 0.0), (5.0, 5.0, 0.0))
        cutter_line = _line_record((0.0, -1.0, 0.0), (0.0, 1.0, 0.0))
        cutter_nurbs = _nurbs_record(2, [0.0, 1.0], [(0.0, -1.0, 0.0), (0.0, 1.0, 0.0)])
        cutter_poly2 = _polyline_record([(0.0, -1.0, 0.0), (0.0, 1.0, 0.0)], [0.0, 1.0])
        cutter_polycurve1 = _polycurve_record([0.0, 1.0], [cutter_line])

        # ExtendCuttingLines=No: no intersection and no extension.
        hits_no, ext_no = self.ncp.extend_line_cutter_record_hits(
            target, cutter_line, False
        )
        self.assertEqual(hits_no, [])
        self.assertFalse(ext_no)

        # ExtendCuttingLines=Yes across LineCurve, degree-1 NURBS, 2-pt Polyline, 1-seg PolyCurve.
        for label, cutter in (
            ("LineCurve", cutter_line),
            ("degree-1 NURBS", cutter_nurbs),
            ("2-pt Polyline", cutter_poly2),
            ("1-seg PolyCurve", cutter_polycurve1),
        ):
            hits, ext = self.ncp.extend_line_cutter_record_hits(target, cutter, True)
            self.assertTrue(ext, label)
            self.assertEqual(len(hits), 1, label)
            pt, t_a, _t_b = hits[0]
            self.assertLessEqual(math.dist(pt, (0.0, 5.0, 0.0)), 1e-12, label)
            self.assertAlmostEqual(t_a, 0.5, places=12, msg=label)
            cuts, rejoin = self.ncp.plan_splits(0.0, 1.0, False, True, [t_a])
            self.assertFalse(rejoin)
            self.assertEqual(len(cuts), 1)
            # Pick at x = 3 -> removes right piece [0, 5] (dist 0.0) and leaves (-5,5,0)->(0,5,0).
            drop_idx, kept = self.ncp.trim_select([3.0, 0.0])
            self.assertEqual((drop_idx, kept), (1, [0]))

    def test_issue_455_non_line_targets_parallel_skew_and_degenerate_live_dll(self):
        # Non-line arc cutter is NOT extended even with ExtendCuttingLines=Yes.
        target_below = _line_record((-5.0, -0.5, 0.0), (5.0, -0.5, 0.0))
        hits_arc_miss, ext_arc_miss = self.ncp.extend_line_cutter_record_hits(
            target_below, _ARC_SEMICIRCLE_RECORD, True
        )
        self.assertEqual(hits_arc_miss, [])
        self.assertFalse(ext_arc_miss)

        # Direct hits on an arc cutter still work without extending it.
        target_cross = _line_record((-5.0, 0.5, 0.0), (5.0, 0.5, 0.0))
        hits_arc_hit, ext_arc_hit = self.ncp.extend_line_cutter_record_hits(
            target_cross, _ARC_SEMICIRCLE_RECORD, True
        )
        self.assertEqual(len(hits_arc_hit), 2)
        self.assertFalse(ext_arc_hit)

        # Curved cubic NURBS and multi-segment polyline cutters are NOT extended.
        target_top = _line_record((-5.0, 5.0, 0.0), (5.0, 5.0, 0.0))
        curved_nurbs = _nurbs_record(
            4,
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [(0.0, -2.0, 0.0), (0.5, -1.0, 0.0), (-0.5, 0.0, 0.0), (0.0, 1.0, 0.0)],
        )
        hits_cn, ext_cn = self.ncp.extend_line_cutter_record_hits(target_top, curved_nurbs, True)
        self.assertEqual((hits_cn, ext_cn), ([], False))

        multi_poly = _polyline_record(
            [(0.0, -2.0, 0.0), (0.0, 0.0, 0.0), (1.0, 1.0, 0.0)], [0.0, 1.0, 2.0]
        )
        hits_mp, ext_mp = self.ncp.extend_line_cutter_record_hits(target_top, multi_poly, True)
        self.assertEqual((hits_mp, ext_mp), ([], False))

        # Line cutter extended against an ArcCurve target and curved cubic NURBS target.
        hits_on_arc, ext_on_arc = self.ncp.extend_line_cutter_record_hits(
            _ARC_SEMICIRCLE_RECORD, _line_record((1.0, -5.0, 0.0), (1.0, -2.0, 0.0)), True
        )
        self.assertTrue(ext_on_arc)
        self.assertEqual(len(hits_on_arc), 1)
        self.assertLessEqual(math.dist(hits_on_arc[0][0], (1.0, 1.0, 0.0)), 1e-12)

        cubic_target = _nurbs_record(
            4,
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [(-4.0, 4.0, 0.0), (-1.0, 5.0, 0.0), (1.0, 5.0, 0.0), (4.0, 4.0, 0.0)],
        )
        hits_on_nurbs, ext_on_nurbs = self.ncp.extend_line_cutter_record_hits(
            cubic_target, _line_record((0.0, -2.0, 0.0), (0.0, 0.0, 0.0)), True
        )
        self.assertTrue(ext_on_nurbs)
        self.assertEqual(len(hits_on_nurbs), 1)
        self.assertLessEqual(math.dist(hits_on_nurbs[0][0], (0.0, 4.75, 0.0)), 1e-12)

        # Parallel and skew non-intersecting lines -> no hits.
        hits_par, ext_par = self.ncp.extend_line_cutter_record_hits(
            target_top, _line_record((0.0, 0.0, 0.0), (5.0, 0.0, 0.0)), True
        )
        self.assertEqual((hits_par, ext_par), ([], True))
        hits_skew, ext_skew = self.ncp.extend_line_cutter_record_hits(
            target_top, _line_record((0.0, -1.0, 1.0), (0.0, 1.0, 1.0)), True
        )
        self.assertEqual((hits_skew, ext_skew), ([], True))

        # Degenerate zero-length cutter -> refused cleanly.
        degen = _line_record((0.0, 0.0, 0.0), (0.0, 0.0, 0.0))
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.extend_line_cutter_record_hits(target_top, degen, True)
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.extend_line_cutter_record_hits(target_top, b"", True)
        with self.assertRaises(self.ncp.CutPolicyInputError):
            self.ncp.extend_line_cutter_record_hits(target_top, curved_nurbs, True, tol=-1.0)

        # Far-from-origin cutter still finds exact intersection with target.
        far_cutter = _line_record((0.0, 1e18, 0.0), (0.0, 2e18, 0.0))
        hits_far, ext_far = self.ncp.extend_line_cutter_record_hits(target_top, far_cutter, True)
        self.assertTrue(ext_far)
        self.assertEqual(len(hits_far), 1)
        self.assertLessEqual(math.dist(hits_far[0][0], (0.0, 5.0, 0.0)), 1e-12)

        # Collinear overlap over multiple polyline segments emits only departure cuts (1.0, 3.0).
        u_shape = _polyline_record(
            [(0.0, 1.0, 0.0), (0.0, 0.0, 0.0), (1.0, 0.0, 0.0), (2.0, 0.0, 0.0), (2.0, 1.0, 0.0)],
            [0.0, 1.0, 2.0, 3.0, 4.0],
        )
        overlap_cutter = _line_record((-1.0, 0.0, 0.0), (3.0, 0.0, 0.0))
        hits_ov, ext_ov = self.ncp.extend_line_cutter_record_hits(u_shape, overlap_cutter, True)
        self.assertTrue(ext_ov)
        self.assertEqual(len(hits_ov), 2)
        self.assertAlmostEqual(hits_ov[0][1], 1.0, places=12)
        self.assertAlmostEqual(hits_ov[1][1], 3.0, places=12)


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm not available on this host")
class Rhino3dmCutPolicyIntegrationTests(unittest.TestCase):
    """End-to-end Split/Trim checks with rhino3dm when bundled SDK is present."""

    @classmethod
    def setUpClass(cls):
        _ensure_native_env()
        with _isolated_narwhal_modules():
            cls.ncp = importlib.import_module("narwhal3d.native_cut_policy")
            cls.ix = importlib.import_module("narwhal3d.intersect")

    def test_split_and_trim_circle_and_line(self):
        r3 = _real_r3
        line = r3.LineCurve(r3.Point3d(0, 0, 0), r3.Point3d(10, 0, 0))
        c1 = r3.LineCurve(r3.Point3d(3, -1, 0), r3.Point3d(3, 1, 0))
        c2 = r3.LineCurve(r3.Point3d(7, -1, 0), r3.Point3d(7, 1, 0))
        pieces = self.ix.split_curve_by(line, [c1, c2])
        self.assertEqual(len(pieces), 3)
        kept = self.ix.trim_curve_by(line, [c1, c2], (5.0, 0.0, 0.0), pieces=pieces)
        self.assertEqual(len(kept), 2)
        self.assertAlmostEqual(kept[0].PointAtEnd.X, 3.0, places=9)
        self.assertAlmostEqual(kept[1].PointAtStart.X, 7.0, places=9)

    def test_issue_455_extend_cutting_lines_sdk_and_trim_cmd_undo(self):
        r3 = _real_r3
        target = r3.LineCurve(r3.Point3d(-5, 5, 0), r3.Point3d(5, 5, 0))
        cutter = r3.LineCurve(r3.Point3d(0, -1, 0), r3.Point3d(0, 1, 0))

        # ExtendCuttingLines=No -> unchanged
        self.assertEqual(len(self.ix.split_curve_by(target, [cutter], extend_cutting_lines=False)), 1)

        # ExtendCuttingLines=Yes -> removes x > 0 and leaves (-5,5,0)->(0,5,0) within 1e-12
        kept = self.ix.trim_curve_by(
            target, [cutter], (3.0, 5.0, 0.0), extend_cutting_lines=True
        )
        self.assertEqual(len(kept), 1)
        self.assertLessEqual(
            math.dist((kept[0].PointAtStart.X, kept[0].PointAtStart.Y, kept[0].PointAtStart.Z), (-5.0, 5.0, 0.0)),
            1e-12,
        )
        self.assertLessEqual(
            math.dist((kept[0].PointAtEnd.X, kept[0].PointAtEnd.Y, kept[0].PointAtEnd.Z), (0.0, 5.0, 0.0)),
            1e-12,
        )

        # Non-line arc cutter is NOT extended even when extend_cutting_lines=True
        arc_cutter = r3.ArcCurve.CreateFromArc(
            r3.Arc(r3.Point3d(0, 0, 0), r3.Point3d(1, 1, 0), r3.Point3d(2, 0, 0))
        )
        non_line_seen = []
        split_arc = self.ix.split_curve_by(
            r3.LineCurve(r3.Point3d(-5, -0.5, 0), r3.Point3d(5, -0.5, 0)),
            [arc_cutter],
            extend_cutting_lines=True,
            non_line_cutters=non_line_seen,
        )
        self.assertEqual(len(split_arc), 1)
        self.assertEqual(len(non_line_seen), 1)

        # TrimCmd option acceptance + single Undo (when bpy is absent, stub minimal model hooks)
        with _isolated_narwhal_modules():
            commands = importlib.import_module("narwhal3d.commands")
            model = importlib.import_module("narwhal3d.model")
            m = model.NarwhalModel()
            ctx = commands.NarwhalContext(m)
            ctx.selected_objects = lambda: []
            ctx.rebuild_display = lambda: None
            ctx.select_by_names = lambda names, already_expanded=False: []
            ctx.object_by_name = lambda name: None

            def _headless_add(geom, base_name, layer_index=None, **_kw):
                ctx.note_change(base_name)
                display_name = ctx.next_name(base_name)
                oid = ctx.model.add_object(geom, display_name, layer_index)
                return oid, display_name

            ctx.add_geometry = _headless_add
            ctx.add_geometry(target, "Target")
            ctx.add_geometry(cutter, "Cutter")
            ctx.add_geometry(arc_cutter, "ArcCutter")

            cmd = commands.TrimCmd()
            opt_msg, done = cmd.feed("ExtendCuttingLines=Yes", ctx)
            self.assertFalse(done)
            self.assertIn("ExtendCuttingLines=Yes", opt_msg or "")
            app_msg, done2 = cmd.feed("ApparentIntersections=No", ctx)
            self.assertFalse(done2)
            self.assertIn("not implemented yet", app_msg or "")

            # Arc cutter with no direct hit reports non-line cutters are not extended
            cmd_arc = commands.TrimCmd()
            cmd_arc.opt["ExtendCuttingLines"] = True
            cmd_arc.args = [["ArcCutter"], (3.0, 5.0, 0.0)]
            arc_msg, _ = cmd_arc.execute(ctx)
            self.assertIn("non-line cutters are not extended", arc_msg)

            before_undo = len(ctx.undo.undo_names())
            cmd.feed("Cutter", ctx)
            cmd.feed("", ctx)
            trim_msg, trim_done = cmd.feed("3,5,0", ctx)
            self.assertFalse(trim_done)
            self.assertTrue(trim_msg.startswith("Trimmed Target"), trim_msg)
            self.assertEqual(len(ctx.undo.undo_names()), before_undo + 1)

            ctx.undo_last()
            restored = ctx.geom_by_name("Target")
            self.assertIsNotNone(restored)
            self.assertAlmostEqual(restored.PointAtStart.X, -5.0, places=12)
            self.assertAlmostEqual(restored.PointAtEnd.X, 5.0, places=12)


if __name__ == "__main__":
    unittest.main(verbosity=2)
