"""Tests for curve Offset corner styles (`Round`, `Smooth`) and options
(`Cap=Flat|Round`, `Loose`, `Trim`, `OutputLayer=Current|Input`).

Covers:
1. Direct Rust C ABI (`narwhal_pure_core`) parity & refusal tests via
   `narwhal3d.native_offset_corners` (runs on all platforms with a built
   pure-core library, including Windows hosts without `rhino3dm`).
2. Full `offset.curve_offset`, `bridge.offset_curve`, and `OffsetCmd` tests
   (including `OutputLayer=Input`, `Cap=Flat|Round` closed-curve refusal,
   `SubCrv` refusal, and exact `rhino3dm` curve verification) whenever
   `rhino3dm` is available.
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
        else ("libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so")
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

    def test_smooth_corner_produces_exact_g2_degree5_bezier(self):
        verts = [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
        segs = native_offset_corners.offset_polyline(
            verts, (0.0, 0.0, 1.0), -1.0, corner="Smooth", trim=True, closed=False
        )
        self.assertEqual(len(segs), 3)
        self.assertEqual(segs[1][0], "smooth_bezier")
        cps = segs[1][1]
        self.assertEqual(len(cps), 6)
        self.assertLess(_dist(cps[0], (4.0, -1.0, 0.0)), 1e-12)
        self.assertLess(_dist(cps[5], (5.0, 0.0, 0.0)), 1e-12)
        # G2 zero-curvature check at start: P0, P1, P2 collinear with equal steps along +X
        d01 = _sub(cps[1], cps[0])
        d12 = _sub(cps[2], cps[1])
        self.assertLess(_dist(_cross(d01, (1.0, 0.0, 0.0)), (0.0, 0.0, 0.0)), 1e-12)
        self.assertLess(_dist(d01, d12), 1e-12)
        # G2 zero-curvature check at end: P3, P4, P5 collinear with equal steps along +Y
        d45 = _sub(cps[5], cps[4])
        d34 = _sub(cps[4], cps[3])
        self.assertLess(_dist(_cross(d45, (0.0, 1.0, 0.0)), (0.0, 0.0, 0.0)), 1e-12)
        self.assertLess(_dist(d45, d34), 1e-12)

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

    def test_loose_points_offset_and_seam_closure(self):
        pts = [(0.0, 0.0, 0.0), (2.0, 0.0, 0.0), (4.0, 0.0, 0.0)]
        moved = native_offset_corners.offset_loose_points(
            pts, (0.0, 0.0, 1.0), 2.0, closed=False
        )
        self.assertEqual(len(moved), 3)
        for orig, off in zip(pts, moved):
            self.assertLess(_dist(off, (orig[0], 2.0, 0.0)), 1e-12)

        sq = [
            (0.0, 0.0, 0.0),
            (4.0, 0.0, 0.0),
            (4.0, 4.0, 0.0),
            (0.0, 4.0, 0.0),
            (0.0, 0.0, 0.0),
        ]
        moved_sq = native_offset_corners.offset_loose_points(
            sq, (0.0, 0.0, 1.0), -1.0, closed=True
        )
        self.assertEqual(len(moved_sq), 5)
        self.assertEqual(moved_sq[0], moved_sq[-1])

        # Periodic cubic closed NURBS control polygon (14 unique + 3 wrapped = 17 CVs)
        periodic = []
        for i in range(14):
            ang = math.tau * i / 14.0
            r = 3.0 + 0.4 * math.cos(3.0 * ang)
            periodic.append((r * math.cos(ang), r * math.sin(ang), 0.0))
        periodic.extend(periodic[:3])
        moved_periodic = native_offset_corners.offset_loose_points(
            periodic, (0.0, 0.0, 1.0), -0.5, closed=True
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

    def test_smooth_corner_polyline_exact_degree5_span(self):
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
        self.assertEqual(blend.Degree, 5)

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

    def test_offset_cmd_output_layer_input_and_subcrv_refusal(self):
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
        ctx.add(r3.LineCurve(r3.Point3d(0.0, 0.0, 0.0), r3.Point3d(4.0, 0.0, 0.0)), "L", idx2)

        cmd = self.commands.OffsetCmd()
        msg, done = cmd.feed("L", ctx)
        self.assertFalse(done)
        msg, done = cmd.feed("SubCrv", ctx)
        self.assertFalse(done)
        self.assertIn("not implemented yet", msg)
        msg, done = cmd.feed("OutputLayer=Input", ctx)
        self.assertFalse(done)
        msg, done = cmd.feed("Cap=Flat", ctx)
        self.assertFalse(done)
        msg, done = cmd.feed("2,1,0", ctx)
        self.assertTrue(done)
        self.assertEqual(ctx.added_layers, [idx2])
        self.assertTrue(ctx.added[0].IsClosed)


if __name__ == "__main__":
    unittest.main(verbosity=2)
