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

    def test_cap_pair_abi_end_matching_closed_loop_and_closed_refusal(self):
        # Line (0,0)->(10,0) with BothSides=Yes offsets (0,1)->(10,1) and (0,-1)->(10,-1).
        rev_second, is_closed, end_cap, start_cap = native_offset_corners.offset_cap_pair(
            (0.0, 1.0, 0.0), (10.0, 1.0, 0.0), (1.0, 0.0, 0.0), (1.0, 0.0, 0.0), False,
            (0.0, -1.0, 0.0), (10.0, -1.0, 0.0), (1.0, 0.0, 0.0), (1.0, 0.0, 0.0), False,
            cap="Round",
        )
        self.assertTrue(rev_second)
        self.assertTrue(is_closed)
        self.assertEqual(end_cap[0], "arc")
        self.assertEqual(start_cap[0], "arc")
        self.assertLess(_dist(end_cap[2], (11.0, 0.0, 0.0)), 1e-12)
        self.assertLess(_dist(start_cap[2], (-1.0, 0.0, 0.0)), 1e-12)

        # Anti-parallel second curve does not reverse.
        rev2, closed2, flat_end, flat_start = native_offset_corners.offset_cap_pair(
            (0.0, 1.0, 0.0), (10.0, 1.0, 0.0), (1.0, 0.0, 0.0), (1.0, 0.0, 0.0), False,
            (10.0, -1.0, 0.0), (0.0, -1.0, 0.0), (-1.0, 0.0, 0.0), (-1.0, 0.0, 0.0), False,
            cap="Flat",
        )
        self.assertFalse(rev2)
        self.assertTrue(closed2)
        self.assertEqual(flat_end, ("line", (10.0, 1.0, 0.0), (10.0, -1.0, 0.0)))
        self.assertEqual(flat_start, ("line", (0.0, -1.0, 0.0), (0.0, 1.0, 0.0)))

        # Closed curve refused by name without fallback.
        with self.assertRaisesRegex(ValueError, "closed curve"):
            native_offset_corners.offset_cap_pair(
                (2.0, 0.0, 0.0), (2.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 1.0, 0.0), True,
                (3.0, 0.0, 0.0), (3.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 1.0, 0.0), False,
                cap="Flat",
            )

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

    def test_issue_511_cap_flat_and_round_exact_areas_and_g1_both_sides(self):
        def _polycurve_area(pc):
            signed_area = 0.0
            for i in range(pc.SegmentCount):
                seg = pc.SegmentCurve(i)
                p0, p1 = seg.PointAtStart, seg.PointAtEnd
                signed_area += 0.5 * (p0.X * p1.Y - p0.Y * p1.X)
                a = seg.TryGetArc()
                if a is not None:
                    dom = seg.Domain
                    mid = seg.PointAt(0.5 * (dom.T0 + dom.T1))
                    cx, cy = p1.X - p0.X, p1.Y - p0.Y
                    sx, sy = mid.X - 0.5 * (p0.X + p1.X), mid.Y - 0.5 * (p0.Y + p1.Y)
                    sign = -1.0 if (cx * sy - cy * sx) >= 0.0 else 1.0
                    r = float(a.Radius)
                    ang = float(a.AngleRadians)
                    signed_area += sign * 0.5 * r * r * (ang - math.sin(ang))
            return abs(signed_area)

        def _tan_angle(t0, t1):
            a = (t0.X, t0.Y, t0.Z)
            b = (t1.X, t1.Y, t1.Z)
            c = _cross(a, b)
            return math.atan2(
                math.sqrt(sum(x * x for x in c)),
                sum(x * y for x, y in zip(a, b)),
            )

        line = r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(10.0, 0.0, 0.0))

        # BothSides=No, Cap=Flat: area 10.0
        no_flat = self.offset.curve_offset(line, 1.0, cap="Flat")
        self.assertIsNotNone(no_flat.curve)
        self.assertTrue(no_flat.curve.IsClosed)
        self.assertEqual(no_flat.curve.SegmentCount, 4)
        self.assertLess(abs(_polycurve_area(no_flat.curve) - 10.0), 1e-12)

        # BothSides=No, Cap=Round: half-circle arcs r=0.5 centered at (0,0.5) & (10,0.5), area 10 + pi*0.25, G1
        no_round = self.offset.curve_offset(line, 1.0, cap="Round")
        self.assertIsNotNone(no_round.curve)
        self.assertTrue(no_round.curve.IsClosed)
        self.assertEqual(no_round.curve.SegmentCount, 4)
        self.assertLess(abs(_polycurve_area(no_round.curve) - (10.0 + math.pi * 0.25)), 1e-9)
        for seg_idx, expected_center in ((1, (10.0, 0.5, 0.0)), (3, (0.0, 0.5, 0.0))):
            seg = no_round.curve.SegmentCurve(seg_idx)
            self.assertEqual(seg.Degree, 2)
            self.assertTrue(seg.IsRational)
            arc = seg.TryGetArc()
            self.assertIsNotNone(arc)
            self.assertLess(abs(float(arc.Radius) - 0.5), 1e-9)
            self.assertLess(_dist((arc.Center.X, arc.Center.Y, arc.Center.Z), expected_center), 1e-9)
        for i in range(4):
            s0 = no_round.curve.SegmentCurve(i)
            s1 = no_round.curve.SegmentCurve((i + 1) % 4)
            self.assertLess(_tan_angle(s0.TangentAtEnd, s1.TangentAtStart), 1e-9)

        # BothSides=Yes, Cap=Flat: 4 lines, area 20.0
        off_pos = self.offset.curve_offset(line, 1.0, cap="None").curve
        off_neg = self.offset.curve_offset(line, -1.0, cap="None").curve
        yes_flat = self.offset.cap_offset_pair(off_pos, off_neg, cap="Flat")
        self.assertTrue(yes_flat.IsClosed)
        self.assertEqual(yes_flat.SegmentCount, 4)
        self.assertLess(abs(_polycurve_area(yes_flat) - 20.0), 1e-12)

        # BothSides=Yes, Cap=Round: arcs r=1 centered at (0,0) & (10,0), area 20 + pi, G1
        yes_round = self.offset.cap_offset_pair(off_pos, off_neg, cap="Round")
        self.assertTrue(yes_round.IsClosed)
        self.assertEqual(yes_round.SegmentCount, 4)
        self.assertLess(abs(_polycurve_area(yes_round) - (20.0 + math.pi)), 1e-9)
        for seg_idx, expected_center in ((1, (10.0, 0.0, 0.0)), (3, (0.0, 0.0, 0.0))):
            seg = yes_round.SegmentCurve(seg_idx)
            self.assertEqual(seg.Degree, 2)
            self.assertTrue(seg.IsRational)
            arc = seg.TryGetArc()
            self.assertIsNotNone(arc)
            self.assertLess(abs(float(arc.Radius) - 1.0), 1e-9)
            self.assertLess(_dist((arc.Center.X, arc.Center.Y, arc.Center.Z), expected_center), 1e-9)
        for i in range(4):
            s0 = yes_round.SegmentCurve(i)
            s1 = yes_round.SegmentCurve((i + 1) % 4)
            self.assertLess(_tan_angle(s0.TangentAtEnd, s1.TangentAtStart), 1e-9)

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

        # 6. OffsetCmd BothSides=Yes + Cap=Flat and Cap=Round, closed-input refusal, and one Undo step.
        ctx.add(r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(10.0, 0.0, 0.0)), "Line10", idx2)
        cmd_yes = self.commands.OffsetCmd()
        cmd_yes.feed("Line10", ctx)
        cmd_yes.feed("BothSides=Yes", ctx)
        cmd_yes.feed("Cap=Round", ctx)
        cmd_yes.feed("Distance=1", ctx)
        msg_yes, done_yes = cmd_yes.feed("5,2,0", ctx)
        self.assertTrue(done_yes)
        self.assertIn("both sides", msg_yes)
        self.assertTrue(ctx.added[-1].IsClosed)
        self.assertEqual(ctx.added[-1].SegmentCount, 4)
        self.assertEqual(ctx.added_layers[-1], idx2)

        # Closed input refused by name in OffsetCmd without adding anything.
        ctx.add(
            r3.NurbsCurve.CreateFromCircle(r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 2.0)),
            "ClosedCirc",
            idx2,
        )
        added_before = len(ctx.added)
        objects_before = len(mdl.file.Objects)
        cmd_closed = self.commands.OffsetCmd()
        cmd_closed.feed("ClosedCirc", ctx)
        cmd_closed.feed("Cap=Flat", ctx)
        msg_closed, done_closed = cmd_closed.feed("5,0,0", ctx)
        self.assertTrue(done_closed)
        self.assertIn("Cap", msg_closed)
        self.assertIn("closed curve", msg_closed)
        self.assertEqual(len(ctx.added), added_before)
        self.assertEqual(len(mdl.file.Objects), objects_before)


if __name__ == "__main__":
    unittest.main(verbosity=2)
