"""Parity, boundary, Undo, and unit tests for Rust-backed BoundingBox math.

Standalone tests verify ``narwhal3d.bounding_boxes`` directly against the
compiled ``narwhal_pure_core`` shared library with ``cplane.CPlane``.
Host command tests (``BoundingBoxCmd``, Undo, document units) run when
``rhino3dm`` is available in the active Python environment.
"""
from __future__ import annotations

import copy
import ctypes
import importlib.util
import math
import os
from pathlib import Path
import struct
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg

from narwhal3d import bounding_boxes, cplane  # noqa: E402

try:
    import rhino3dm as r3
    _HAVE_RHINO3DM = True
except ImportError:
    r3 = None
    _HAVE_RHINO3DM = False


def _bits(x):
    return struct.pack(">d", float(x)).hex()


def _load_pkg_module(name, rel):
    full = f"narwhal3d.{name}"
    if full in sys.modules:
        return sys.modules[full]
    spec = importlib.util.spec_from_file_location(full, ROOT / rel)
    mod = importlib.util.module_from_spec(spec)
    sys.modules[full] = mod
    spec.loader.exec_module(mod)
    return mod


class BoundingBoxNativeTests(unittest.TestCase):
    def setUp(self):
        bounding_boxes._reset_for_tests()

    def test_corners_order_and_extrema(self):
        before = bounding_boxes._native_calls
        got = bounding_boxes.corners((-1.5, 0.0, 2.25), (3.5, 4.0, -0.5))
        self.assertEqual(bounding_boxes._native_calls, before + 1)
        expected = (
            (-1.5, 0.0, 2.25),
            (-1.5, 0.0, -0.5),
            (-1.5, 4.0, 2.25),
            (-1.5, 4.0, -0.5),
            (3.5, 0.0, 2.25),
            (3.5, 0.0, -0.5),
            (3.5, 4.0, 2.25),
            (3.5, 4.0, -0.5),
        )
        self.assertEqual(got, expected)

    def test_frame_bounds_world_translated_and_rotated_no_host_callbacks(self):
        # Verify frame_bounds produces exact frame projections and NEVER invokes
        # host callbacks (from_world / to_world) inside numeric loops.
        s = math.sqrt(0.5)
        frames = [
            cplane.CPlane(),
            cplane.CPlane(origin=(10.0, -5.0, 2.0)),
            cplane.CPlane(origin=(10.0, -5.0, 2.0), xaxis=(s, s, 0.0), yaxis=(-s, s, 0.0)),
            cplane.WORLD_FRONT,
            cplane.WORLD_RIGHT,
            cplane.CPlane(origin=(-3.5, 4.25, 1.5),
                          xaxis=(0.5, math.sqrt(0.75), 0.0),
                          yaxis=(-math.sqrt(0.75) * math.sqrt(0.75), 0.5 * math.sqrt(0.75), 0.5)),
        ]
        boxes = [
            ((0.0, 0.0, 0.0), (1.0, 2.0, 3.0)),
            ((10.0, -5.0, 2.0), (12.0, -3.0, 7.0)),
            ((-4.25, -1.5, -9.0), (2.75, 6.5, 3.5)),
        ]

        for frame in frames:
            for lo, hi in boxes:
                with self.subTest(frame=frame.origin, lo=lo, hi=hi):
                    # Compute independent expected coordinates from explicit frame values.
                    corners_expected = [
                        (x, y, z)
                        for x in (lo[0], hi[0])
                        for y in (lo[1], hi[1])
                        for z in (lo[2], hi[2])
                    ]
                    projected = [frame.from_world(p) for p in corners_expected]
                    want_bounds = (
                        tuple(min(p[i] for p in projected) for i in range(3)),
                        tuple(max(p[i] for p in projected) for i in range(3)),
                    )

                    # Guard against host callbacks inside numeric loops.
                    class GuardedFrame:
                        origin = frame.origin
                        xaxis = frame.xaxis
                        yaxis = frame.yaxis
                        zaxis = frame.zaxis

                        def from_world(self, _point):
                            raise AssertionError("from_world callback must not be called")

                        def to_world(self, *_args):
                            raise AssertionError("to_world callback must not be called")

                    before = bounding_boxes._native_calls
                    got_bounds = bounding_boxes.frame_bounds(lo, hi, GuardedFrame())
                    self.assertEqual(bounding_boxes._native_calls, before + 1)
                    self.assertEqual(
                        [_bits(v) for pt in got_bounds for v in pt],
                        [_bits(v) for pt in want_bounds for v in pt],
                    )

                    got_pts = bounding_boxes.box_points(got_bounds, GuardedFrame())
                    want_pts = (
                        frame.to_world(want_bounds[0][0], want_bounds[0][1], want_bounds[0][2]),
                        frame.to_world(want_bounds[1][0], want_bounds[1][1], want_bounds[0][2]),
                        float(want_bounds[1][2] - want_bounds[0][2]),
                    )
                    self.assertEqual(
                        [_bits(v) for v in (*got_pts[0], *got_pts[1], got_pts[2])],
                        [_bits(v) for v in (*want_pts[0], *want_pts[1], want_pts[2])],
                    )

    def test_frame_without_zaxis_derives_right_handed_normal_in_rust(self):
        frame = types.SimpleNamespace(
            origin=(1.0, 2.0, 3.0),
            xaxis=(0.0, 1.0, 0.0),
            yaxis=(-1.0, 0.0, 0.0),
        )
        got = bounding_boxes.frame_bounds((0.0, 1.0, 2.0), (3.0, 4.0, 5.0), frame)
        self.assertEqual(got, ((-1.0, -2.0, -1.0), (2.0, 1.0, 2.0)))
        pts = bounding_boxes.box_points(got, frame)
        self.assertEqual(pts, ((3.0, 1.0, 2.0), (0.0, 4.0, 2.0), 3.0))

        frame2 = types.SimpleNamespace(
            origin=(10.0, 20.0, 30.0),
            xaxis=(0.0, 1.0, 0.0),
            yaxis=(-1.0, 0.0, 0.0),
        )
        self.assertEqual(
            bounding_boxes.frame_bounds((10.0, 20.0, 30.0), (12.0, 23.0, 34.0), frame2),
            ((0.0, -2.0, 0.0), (3.0, 0.0, 4.0)),
        )

    def test_union_bounds_single_multiple_generator_extrema_and_empty(self):
        with self.assertRaisesRegex(ValueError, "at least one bound is required"):
            bounding_boxes.union_bounds([])
        with self.assertRaisesRegex(ValueError, "at least one bound is required"):
            bounding_boxes.union_bounds(x for x in ())

        single = bounding_boxes.union_bounds([((-5.0, -2.0, 0.0), (1.0, 3.0, 4.0))])
        self.assertEqual(single, ((-5.0, -2.0, 0.0), (1.0, 3.0, 4.0)))

        items = [
            ((-1.0, 2.0, -3.0), (4.0, 5.0, 6.0)),
            ((-10.0, 1.0, 0.0), (2.0, 8.0, 7.0)),
            ((0.0, -4.0, -9.0), (9.0, 3.0, 1.0)),
        ]
        got = bounding_boxes.union_bounds(item for item in items)
        self.assertEqual(got, ((-10.0, -4.0, -9.0), (9.0, 8.0, 7.0)))

    def test_report_formatting(self):
        text = bounding_boxes.report("Box1", ((-1.0, 2.0, 0.0), (3.0, 5.0, 4.5)))
        self.assertEqual(text, "Box1: min (-1, 2, 0) max (3, 5, 4.5) size (4 x 3 x 4.5)")

    def test_nonfinite_and_malformed_inputs_raise_value_error(self):
        for bad in (float("nan"), float("inf"), float("-inf")):
            with self.assertRaises(ValueError):
                bounding_boxes.corners((bad, 0.0, 0.0), (1.0, 1.0, 1.0))
            with self.assertRaises(ValueError):
                bounding_boxes.union_bounds([((0.0, 0.0, 0.0), (1.0, bad, 1.0))])
        with self.assertRaises(ValueError):
            bounding_boxes.corners((0.0, 0.0), (1.0, 1.0, 1.0))
        with self.assertRaises(ValueError):
            bounding_boxes.frame_bounds((0.0, 0.0, 0.0), (1.5e308, 1.5e308, 0.0),
                                        cplane.CPlane(xaxis=(math.sqrt(0.5), math.sqrt(0.5), 0.0),
                                                      yaxis=(-math.sqrt(0.5), math.sqrt(0.5), 0.0)))

    def test_missing_stale_bad_abi_and_protocol_fail_without_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(os.environ, NARWHAL_PURE_CORE=str(Path(tmp) / "missing_lib")):
                bounding_boxes._reset_for_tests()
                with self.assertRaises(bounding_boxes.NativeBoundingBoxError):
                    bounding_boxes.corners((0.0, 0.0, 0.0), (1.0, 1.0, 1.0))

        with patch.object(bounding_boxes, "_cache", None), \
                patch.object(bounding_boxes.ctypes, "CDLL", return_value=object()):
            with self.assertRaises(bounding_boxes.NativeBoundingBoxError):
                bounding_boxes.corners((0.0, 0.0, 0.0), (1.0, 1.0, 1.0))

        class BadVersion:
            narwhal_pure_core_abi_version = lambda self: 999

        with patch.object(bounding_boxes, "_cache", None), \
                patch.object(bounding_boxes.ctypes, "CDLL", return_value=BadVersion()):
            with self.assertRaises(bounding_boxes.NativeBoundingBoxError):
                bounding_boxes.corners((0.0, 0.0, 0.0), (1.0, 1.0, 1.0))

        def corrupt_on_error(*args):
            out = ctypes.cast(args[-2], ctypes.POINTER(ctypes.c_double))
            out[0] = 42.0
            return -2

        with patch.object(bounding_boxes, "_binding", return_value={"corners": corrupt_on_error}):
            with self.assertRaisesRegex(bounding_boxes.NativeBoundingBoxError, "wrote output buffer"):
                bounding_boxes.corners((0.0, 0.0, 0.0), (1.0, 1.0, 1.0))

        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(os.environ, NARWHAL_PURE_CORE=str(Path(tmp) / "missing_lib")):
                bounding_boxes._reset_for_tests()
                with self.assertRaises(bounding_boxes.NativeBoundingBoxError):
                    bounding_boxes.face_rectangles(((0.0, 0.0, 0.0), (10.0, 4.0, 2.0)), cplane.CPlane())

    def test_face_rectangles_3d_flat_rotated_and_degenerate(self):
        world = cplane.CPlane()
        before = bounding_boxes._native_calls
        rects = bounding_boxes.face_rectangles(((0.0, 0.0, 0.0), (10.0, 4.0, 2.0)), world)
        self.assertEqual(bounding_boxes._native_calls, before + 1)
        self.assertEqual(len(rects), 6)

        box_corners = set(bounding_boxes.corners((0.0, 0.0, 0.0), (10.0, 4.0, 2.0)))
        areas = []
        for rect in rects:
            self.assertEqual(len(rect), 5)
            self.assertEqual(rect[0], rect[4])
            for pt in rect:
                self.assertIn(pt, box_corners)
            e1 = tuple(rect[1][i] - rect[0][i] for i in range(3))
            e2 = tuple(rect[3][i] - rect[0][i] for i in range(3))
            cx = e1[1] * e2[2] - e1[2] * e2[1]
            cy = e1[2] * e2[0] - e1[0] * e2[2]
            cz = e1[0] * e2[1] - e1[1] * e2[0]
            areas.append(math.sqrt(cx * cx + cy * cy + cz * cz))
        areas.sort()
        for got, want in zip(areas, (8.0, 8.0, 20.0, 20.0, 40.0, 40.0)):
            self.assertAlmostEqual(got, want, delta=1e-12)

        # Flat 6x6 in XY at z=0 -> 1 closed rectangle
        flat_xy = bounding_boxes.face_rectangles(((-3.0, -3.0, 0.0), (3.0, 3.0, 0.0)), world)
        self.assertEqual(len(flat_xy), 1)
        self.assertEqual(flat_xy[0][0], flat_xy[0][4])
        for pt in flat_xy[0]:
            self.assertAlmostEqual(pt[2], 0.0, delta=1e-12)

        # Flat in XZ and YZ -> 1 closed rectangle each
        self.assertEqual(
            len(bounding_boxes.face_rectangles(((0.0, 2.0, 0.0), (4.0, 2.0, 5.0)), world)), 1)
        self.assertEqual(
            len(bounding_boxes.face_rectangles(((1.0, 0.0, 0.0), (1.0, 3.0, 5.0)), world)), 1)

        # Rotated CPlane without host callbacks
        s = math.sqrt(0.5)
        rot = cplane.CPlane(origin=(1.0, 2.0, 0.0), xaxis=(s, s, 0.0), yaxis=(-s, s, 0.0))

        class GuardedFrame:
            origin = rot.origin
            xaxis = rot.xaxis
            yaxis = rot.yaxis
            zaxis = rot.zaxis

            def from_world(self, _point):
                raise AssertionError("from_world callback must not be called")

            def to_world(self, *_args):
                raise AssertionError("to_world callback must not be called")

        rot_rects = bounding_boxes.face_rectangles(((0.0, 0.0, 0.0), (4.0, 2.0, 3.0)), GuardedFrame())
        self.assertEqual(len(rot_rects), 6)
        for rect in rot_rects:
            self.assertEqual(rect[0], rect[4])
            for pt in rect:
                u, v, w = rot.from_world(pt)
                self.assertTrue(abs(u - 0.0) <= 1e-12 or abs(u - 4.0) <= 1e-12)
                self.assertTrue(abs(v - 0.0) <= 1e-12 or abs(v - 2.0) <= 1e-12)
                self.assertTrue(abs(w - 0.0) <= 1e-12 or abs(w - 3.0) <= 1e-12)

        # Degenerate line and point -> 0 rectangles
        self.assertEqual(
            bounding_boxes.face_rectangles(((0.0, 0.0, 0.0), (5.0, 0.0, 0.0)), world), ())
        self.assertEqual(
            bounding_boxes.face_rectangles(((1.0, 2.0, 3.0), (1.0, 2.0, 3.0)), world), ())


@unittest.skipUnless(_HAVE_RHINO3DM, "rhino3dm unavailable")
class BoundingBoxCommandHostTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        for name, rel in (
            ("cplane", "narwhal3d/cplane.py"),
            ("bridge", "narwhal3d/bridge.py"),
            ("analysis", "narwhal3d/analysis.py"),
            ("arclength", "narwhal3d/arclength.py"),
            ("model", "narwhal3d/model.py"),
            ("options", "narwhal3d/options.py"),
            ("undo", "narwhal3d/undo.py"),
            ("commands", "narwhal3d/commands.py"),
        ):
            _load_pkg_module(name, rel)
        cls.commands = sys.modules["narwhal3d.commands"]
        cls.model = sys.modules["narwhal3d.model"]
        cls.bridge = sys.modules["narwhal3d.bridge"]

    def _make_ctx(self, unit_name="Millimeters"):
        commands = self.commands
        mdl = self.model.NarwhalModel()
        if unit_name == "Inches":
            mdl.file.Settings.ModelUnitSystem = r3.UnitSystem.Inches
        else:
            mdl.file.Settings.ModelUnitSystem = r3.UnitSystem.Millimeters

        class HeadlessCtx(commands.NarwhalContext):
            def __init__(self, m):
                super().__init__(m)
                self._selected = []
                self._cplane = cplane.CPlane()

            def add_geometry(self, geom, base_name, layer_index=0):
                self.note_change(base_name)
                display = self.next_name(base_name)
                obj_id, _ = self.model.add_object(geom, display, layer_index)
                return obj_id, display

            def rebuild_display(self):
                pass

            def selected_objects(self):
                return [types.SimpleNamespace(name=n) for n in self._selected]

            def active_cplane(self):
                return self._cplane

        return HeadlessCtx(mdl)

    def _assert_brep_bbox(self, geom, want_min, want_max, tol=1e-9):
        bb = geom.GetBoundingBox()
        got = (bb.Min.X, bb.Min.Y, bb.Min.Z, bb.Max.X, bb.Max.Y, bb.Max.Z)
        want = (*want_min, *want_max)
        for g, w in zip(got, want):
            self.assertAlmostEqual(g, w, delta=tol, msg=f"got={got} want={want}")

    def test_command_cplane_world_cumulative_undo_redo_and_units(self):
        s = math.sqrt(0.5)
        rot_cplane = cplane.CPlane(origin=(1.0, 1.0, 0.0),
                                   xaxis=(s, s, 0.0), yaxis=(-s, s, 0.0))

        for unit_name in ("Millimeters", "Inches"):
            with self.subTest(unit=unit_name):
                # 1. CoordinateSystem='CPlane', Cumulative=True (default)
                ctx = self._make_ctx(unit_name)
                b1 = self.bridge.make_box((0.0, 0.0, 0.0), (2.0, 1.0, 0.0), 3.0)
                b2 = self.bridge.make_box(
                    (4.0, 2.0, 1.0), (5.0, 4.0, 1.0), 2.0,
                    plane=cplane.CPlane(origin=(0.0, 0.0, 1.0)),
                )
                ctx.model.add_object(b1, "B1", 0)
                ctx.model.add_object(b2, "B2", 0)
                ctx._cplane = rot_cplane
                ctx._selected = ["B1", "B2"]

                cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
                msg, done = cmd.begin(ctx)
                self.assertTrue(done)
                want_cp_bounds = ((-2.0 * s, -3.0 * s, 0.0), (7.0 * s, s, 3.0))
                self.assertEqual(len(ctx.model.file.Objects), 3)
                created_obj = ctx.model.file.Objects[2]
                self.assertEqual(
                    msg,
                    bounding_boxes.report(created_obj.Attributes.Name, want_cp_bounds),
                )
                self._assert_brep_bbox(created_obj.Geometry, (-0.5, -1.5, 0.0), (6.0, 5.0, 3.0))

                undo_msg, _ = copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
                self.assertIn("Undo", undo_msg)
                self.assertEqual(len(ctx.model.file.Objects), 2)
                redo_msg, _ = copy.deepcopy(self.commands.COMMANDS["redo"]).begin(ctx)
                self.assertIn("Redo", redo_msg)
                self.assertEqual(len(ctx.model.file.Objects), 3)
                self._assert_brep_bbox(ctx.model.file.Objects[2].Geometry,
                                       (-0.5, -1.5, 0.0), (6.0, 5.0, 3.0))

                # 2. CoordinateSystem='World', Cumulative=True (ignores active rotated CPlane)
                cmd_w = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
                cmd_w.opt["CoordinateSystem"] = "World"
                msg_w, done_w = cmd_w.begin(ctx)
                self.assertTrue(done_w)
                self.assertEqual(len(ctx.model.file.Objects), 4)
                world_obj = ctx.model.file.Objects[3]
                self.assertEqual(
                    msg_w,
                    bounding_boxes.report(
                        world_obj.Attributes.Name, ((0.0, 0.0, 0.0), (5.0, 4.0, 3.0))),
                )
                self._assert_brep_bbox(world_obj.Geometry, (0.0, 0.0, 0.0), (5.0, 4.0, 3.0))
                copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
                self.assertEqual(len(ctx.model.file.Objects), 3)

                # 3. CoordinateSystem='World', Cumulative=False -> 2 boxes, 1 Undo step
                cmd_wc = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
                cmd_wc.opt["CoordinateSystem"] = "World"
                cmd_wc.opt["Cumulative"] = False
                msg_wc, done_wc = cmd_wc.begin(ctx)
                self.assertTrue(done_wc)
                self.assertEqual(len(ctx.model.file.Objects), 5)
                wc1, wc2 = ctx.model.file.Objects[3], ctx.model.file.Objects[4]
                self.assertEqual(
                    msg_wc.splitlines(),
                    [
                        bounding_boxes.report(
                            wc1.Attributes.Name, ((0.0, 0.0, 0.0), (2.0, 1.0, 3.0))),
                        bounding_boxes.report(
                            wc2.Attributes.Name, ((4.0, 2.0, 1.0), (5.0, 4.0, 3.0))),
                    ],
                )
                self._assert_brep_bbox(wc1.Geometry, (0.0, 0.0, 0.0), (2.0, 1.0, 3.0))
                self._assert_brep_bbox(wc2.Geometry, (4.0, 2.0, 1.0), (5.0, 4.0, 3.0))
                copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
                self.assertEqual(len(ctx.model.file.Objects), 3)
                copy.deepcopy(self.commands.COMMANDS["redo"]).begin(ctx)
                self.assertEqual(len(ctx.model.file.Objects), 5)

                # 4. CoordinateSystem='CPlane', Cumulative=False -> 2 rotated boxes, 1 Undo step
                cmd_cc = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
                cmd_cc.opt["CoordinateSystem"] = "CPlane"
                cmd_cc.opt["Cumulative"] = False
                msg_cc, done_cc = cmd_cc.begin(ctx)
                self.assertTrue(done_cc)
                b1_cp = ((-2.0 * s, -2.0 * s, 0.0), (s, s, 3.0))
                b2_cp = ((4.0 * s, -3.0 * s, 1.0), (7.0 * s, 0.0, 3.0))
                self.assertEqual(len(ctx.model.file.Objects), 7)
                cc1, cc2 = ctx.model.file.Objects[5], ctx.model.file.Objects[6]
                self.assertEqual(
                    msg_cc.splitlines(),
                    [
                        bounding_boxes.report(cc1.Attributes.Name, b1_cp),
                        bounding_boxes.report(cc2.Attributes.Name, b2_cp),
                    ],
                )
                self._assert_brep_bbox(cc1.Geometry, (-0.5, -1.0, 0.0), (2.5, 2.0, 3.0))
                self._assert_brep_bbox(cc2.Geometry, (3.0, 1.5, 1.0), (6.0, 4.5, 3.0))
                copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
                self.assertEqual(len(ctx.model.file.Objects), 5)

    def test_command_refuses_unsupported_output_and_empty_selection(self):
        ctx = self._make_ctx()
        ctx.model.add_object(self.bridge.make_box((0, 0, 0), (1, 1, 0), 1.0), "B1", 0)
        ctx._selected = ["B1"]
        cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd.opt["Output"] = "Meshes"
        msg, done = cmd.begin(ctx)
        self.assertTrue(done)
        self.assertIn("Meshes", msg)
        self.assertIn("not implemented yet", msg)
        self.assertEqual(len(ctx.model.file.Objects), 1)

        ctx._selected = []
        cmd2 = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        msg2, done2 = cmd2.begin(ctx)
        self.assertFalse(done2)
        msg3, done3 = cmd2.feed("", ctx)
        self.assertTrue(done3)
        self.assertIn("cancelled", msg3)
        self.assertEqual(len(ctx.model.file.Objects), 1)

    def test_command_output_curves_3d_box_grouped_and_single_undo(self):
        ctx = self._make_ctx()
        box = self.bridge.make_box((0.0, 0.0, 0.0), (10.0, 4.0, 0.0), 2.0)
        ctx.model.add_object(box, "Box10x4x2", 0)
        ctx._selected = ["Box10x4x2"]

        cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd.opt["CoordinateSystem"] = "World"
        cmd.opt["Output"] = "Curves"
        msg, done = cmd.begin(ctx)
        self.assertTrue(done)
        self.assertIn("Group0", msg)
        self.assertEqual(len(ctx.model.file.Objects), 7)  # 1 source + 6 face curves
        self.assertEqual(len(ctx.model.file.Groups), 1)

        curves = [ctx.model.file.Objects[i] for i in range(1, 7)]
        group_ids = set()
        for fobj in curves:
            crv = fobj.Geometry
            self.assertTrue(crv.IsClosed)
            self.assertTrue(crv.IsPlanar())
            glist = list(fobj.Attributes.GetGroupList2() or [])
            self.assertEqual(len(glist), 1)
            group_ids.add(glist[0])
        self.assertEqual(len(group_ids), 1)

        # Single Undo removes all 6 created curves and the group
        undo_msg, _ = copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
        self.assertIn("Undo", undo_msg)
        self.assertEqual(len(ctx.model.file.Objects), 1)
        self.assertEqual(len(ctx.model.file.Groups), 0)

        # Redo restores all 6 curves in the same single group
        redo_msg, _ = copy.deepcopy(self.commands.COMMANDS["redo"]).begin(ctx)
        self.assertIn("Redo", redo_msg)
        self.assertEqual(len(ctx.model.file.Objects), 7)
        self.assertEqual(len(ctx.model.file.Groups), 1)
        for i in range(1, 7):
            self.assertEqual(len(list(ctx.model.file.Objects[i].Attributes.GetGroupList2() or [])), 1)

    def test_command_output_curves_planar_circle_one_rectangle(self):
        ctx = self._make_ctx()
        circle = self.bridge.make_circle((0.0, 0.0, 0.0), 3.0)
        ctx.model.add_object(circle, "CircleR3", 0)
        ctx._selected = ["CircleR3"]

        cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd.opt["CoordinateSystem"] = "World"
        cmd.opt["Output"] = "Curves"
        msg, done = cmd.begin(ctx)
        self.assertTrue(done)
        self.assertIn("6 x 6 x 0", msg)
        self.assertEqual(len(ctx.model.file.Objects), 2)  # 1 circle + 1 rectangle
        self.assertEqual(len(ctx.model.file.Groups), 0)

        rect_obj = ctx.model.file.Objects[1]
        self.assertTrue(rect_obj.Geometry.IsClosed)
        self.assertTrue(rect_obj.Geometry.IsPlanar())
        self._assert_brep_bbox(rect_obj.Geometry, (-3.0, -3.0, 0.0), (3.0, 3.0, 0.0))

        copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
        self.assertEqual(len(ctx.model.file.Objects), 1)

    def test_command_output_curves_rotated_cplane_and_cumulative_false(self):
        s = math.sqrt(0.5)
        rot_cplane = cplane.CPlane(origin=(1.0, 1.0, 0.0),
                                   xaxis=(s, s, 0.0), yaxis=(-s, s, 0.0))
        ctx = self._make_ctx()
        b1 = self.bridge.make_box((0.0, 0.0, 0.0), (2.0, 1.0, 0.0), 3.0)
        b2 = self.bridge.make_box(
            (4.0, 2.0, 1.0), (5.0, 4.0, 1.0), 2.0,
            plane=cplane.CPlane(origin=(0.0, 0.0, 1.0)),
        )
        ctx.model.add_object(b1, "B1", 0)
        ctx.model.add_object(b2, "B2", 0)
        ctx._cplane = rot_cplane
        ctx._selected = ["B1"]

        # Rotated CPlane single box -> 6 curves aligned to rotated CPlane in 1 group
        cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd.opt["CoordinateSystem"] = "CPlane"
        cmd.opt["Output"] = "Curves"
        _msg, done = cmd.begin(ctx)
        self.assertTrue(done)
        self.assertEqual(len(ctx.model.file.Objects), 8)  # 2 sources + 6 curves
        b1_cp = ((-2.0 * s, -2.0 * s, 0.0), (s, s, 3.0))
        for i in range(2, 8):
            crv = ctx.model.file.Objects[i].Geometry
            self.assertTrue(crv.IsClosed)
            self.assertTrue(crv.IsPlanar())
            p = crv.PointAtStart
            u, v, w = rot_cplane.from_world((p.X, p.Y, p.Z))
            self.assertTrue(abs(u - b1_cp[0][0]) <= 1e-9 or abs(u - b1_cp[1][0]) <= 1e-9)
            self.assertTrue(abs(v - b1_cp[0][1]) <= 1e-9 or abs(v - b1_cp[1][1]) <= 1e-9)
            self.assertTrue(abs(w - b1_cp[0][2]) <= 1e-9 or abs(w - b1_cp[1][2]) <= 1e-9)

        copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
        self.assertEqual(len(ctx.model.file.Objects), 2)

        # Cumulative=False with 2 boxes -> 12 curves in 2 distinct groups, 1 Undo removes all
        ctx._selected = ["B1", "B2"]
        cmd_nc = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd_nc.opt["CoordinateSystem"] = "World"
        cmd_nc.opt["Cumulative"] = False
        cmd_nc.opt["Output"] = "Curves"
        _msg2, done2 = cmd_nc.begin(ctx)
        self.assertTrue(done2)
        self.assertEqual(len(ctx.model.file.Objects), 14)  # 2 + 6 + 6
        g1 = {list(ctx.model.file.Objects[i].Attributes.GetGroupList2() or [])[0] for i in range(2, 8)}
        g2 = {list(ctx.model.file.Objects[i].Attributes.GetGroupList2() or [])[0] for i in range(8, 14)}
        self.assertEqual(len(g1), 1)
        self.assertEqual(len(g2), 1)
        self.assertNotEqual(g1, g2)
        copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
        self.assertEqual(len(ctx.model.file.Objects), 2)

    def test_command_output_solids_planar_is_one_rectangle_and_line_refused(self):
        # A flat object used to crash Output=Solids (CreateFromBox -> None -> .Transform).
        ctx = self._make_ctx()
        circle = self.bridge.make_circle((0.0, 0.0, 0.0), 3.0)
        ctx.model.add_object(circle, "CircleR3", 0)
        ctx._selected = ["CircleR3"]
        cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd.opt["CoordinateSystem"] = "CPlane"
        cmd.opt["Output"] = "Solids"
        msg, done = cmd.begin(ctx)
        self.assertTrue(done)
        self.assertIn("6 x 6 x 0", msg)
        self.assertEqual(len(ctx.model.file.Objects), 2)
        rect = ctx.model.file.Objects[1].Geometry
        self.assertTrue(rect.IsClosed and rect.IsPlanar())
        self._assert_brep_bbox(rect, (-3.0, -3.0, 0.0), (3.0, 3.0, 0.0))
        copy.deepcopy(self.commands.COMMANDS["undo"]).begin(ctx)
        self.assertEqual(len(ctx.model.file.Objects), 1)

        line = self.bridge.make_polyline([(0.0, 0.0, 0.0), (5.0, 0.0, 0.0)], degree=1)
        ctx.model.add_object(line, "LineX", 0)
        ctx._selected = ["LineX"]
        cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd.opt["Output"] = "Solids"
        msg, done = cmd.begin(ctx)
        self.assertTrue(done)
        self.assertIn("line or a point", msg)
        self.assertEqual(len(ctx.model.file.Objects), 2)

    def test_command_output_curves_degenerate_refuses_cleanly(self):
        ctx = self._make_ctx()
        line = self.bridge.make_polyline([(0.0, 0.0, 0.0), (5.0, 0.0, 0.0)], degree=1)
        ctx.model.add_object(line, "LineX", 0)
        ctx._selected = ["LineX"]

        cmd = copy.deepcopy(self.commands.COMMANDS["boundingbox"])
        cmd.opt["CoordinateSystem"] = "World"
        cmd.opt["Output"] = "Curves"
        msg, done = cmd.begin(ctx)
        self.assertTrue(done)
        self.assertIn("non-degenerate", msg)
        self.assertEqual(len(ctx.model.file.Objects), 1)
        self.assertEqual(len(ctx.model.file.Groups), 0)

    def test_command_refuses_tight_bbox_failure_without_fallback(self):
        ctx = self._make_ctx()
        wave = r3.NurbsCurve.CreateControlPointCurve(
            [r3.Point3d(0, 0, 0), r3.Point3d(2, 6, 0), r3.Point3d(5, -4, 0), r3.Point3d(8, 0, 0)], 3,
        )
        ctx.model.add_object(wave, "Wave", 0)
        ctx._selected = ["Wave"]
        analysis_mod = sys.modules["narwhal3d.analysis"]
        with patch.object(analysis_mod, "bounding_box",
                          side_effect=analysis_mod.TightBoundingBoxError("simulated tight_bbox failure")):
            for key, feed_enter in (("boundingbox", False), ("move", True)):
                cmd = copy.deepcopy(self.commands.COMMANDS[key])
                msg, done = cmd.begin(ctx)
                if feed_enter:
                    msg, done = cmd.feed("", ctx)
                self.assertTrue(done)
                self.assertIn("Wave", msg)
                self.assertIn("simulated tight_bbox failure", msg)
        self.assertEqual(len(ctx.model.file.Objects), 1)


class TightCurveAndMasterBoundingBoxTests(unittest.TestCase):
    """Python-to-DLL integration for native_pure.curve_bounding_box and analysis.bounding_box."""

    def setUp(self):
        self.native_pure = _load_pkg_module("native_pure", "narwhal3d/native_pure.py")
        self.nurbs_data = _load_pkg_module("nurbs_data", "narwhal3d/nurbs_data.py")
        if _HAVE_RHINO3DM:
            self.analysis = _load_pkg_module("analysis", "narwhal3d/analysis.py")
        else:
            stub_r3 = types.ModuleType("rhino3dm")
            with patch.dict(sys.modules, {"rhino3dm": stub_r3}):
                self.analysis = _load_pkg_module("analysis", "narwhal3d/analysis.py")
        self.native_pure._reset_for_tests()

    def test_python_curve_bounding_box_is_deleted(self):
        self.assertFalse(hasattr(self.analysis, "curve_bounding_box"))

    def test_native_pure_curve_bounding_box_cubic_wave_circle_and_kink(self):
        # 1. Degree-3 wave: control hull y in [-4, 6], curve y in [-0.97455.., 1.97010..].
        knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
        cvs = [
            0.0, 0.0, 0.0, 1.0,
            2.0, 6.0, 0.0, 1.0,
            5.0, -4.0, 0.0, 1.0,
            8.0, 0.0, 0.0, 1.0,
        ]
        before = self.native_pure._native_curve_bbox_calls
        lo, hi = self.native_pure.curve_bounding_box(4, knots, cvs, False)
        self.assertEqual(self.native_pure._native_curve_bbox_calls, before + 1)
        s19 = math.sqrt(19.0)
        eval_y = lambda t: 18.0 * t - 48.0 * t * t + 30.0 * t * t * t
        want_ymin = eval_y((8.0 + s19) / 15.0)
        want_ymax = eval_y((8.0 - s19) / 15.0)
        self.assertAlmostEqual(lo[0], 0.0, places=12)
        self.assertAlmostEqual(hi[0], 8.0, places=12)
        self.assertAlmostEqual(lo[1], want_ymin, places=12)
        self.assertAlmostEqual(hi[1], want_ymax, places=12)
        self.assertAlmostEqual(lo[2], 0.0, places=12)
        self.assertAlmostEqual(hi[2], 0.0, places=12)

        # 2. Rational quadratic circle r=5 rotated by 25 deg -> exact [-5, 5]^2.
        r = 5.0
        w = math.sqrt(0.5)
        cknots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0]
        raw = [
            (r, 0.0, 1.0), (r, r, w), (0.0, r, 1.0), (-r, r, w),
            (-r, 0.0, 1.0), (-r, -r, w), (0.0, -r, 1.0), (r, -r, w), (r, 0.0, 1.0),
        ]
        ca, sa = math.cos(math.radians(25.0)), math.sin(math.radians(25.0))
        ccvs = []
        for x, y, wt in raw:
            rx = x * ca - y * sa
            ry = x * sa + y * ca
            ccvs.extend((rx * wt, ry * wt, 0.0, wt))
        lo_c, hi_c = self.native_pure.curve_bounding_box(3, cknots, ccvs, True)
        for got, want in zip((*lo_c, *hi_c), (-5.0, -5.0, 0.0, 5.0, 5.0, 0.0)):
            self.assertAlmostEqual(got, want, places=12)

        # 3. C0 kinked polycurve (multiplicity-3 interior knot at t=1.0).
        kknots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0]
        kcvs = [
            0.0, 0.0, 0.0, 1.0,
            0.5, 1.5, 0.3, 1.0,
            1.2, 3.2, 0.7, 1.0,
            2.0, 5.0, 1.0, 1.0,
            2.8, 3.0, 0.6, 1.0,
            3.5, 1.2, 0.2, 1.0,
            4.0, 0.0, 0.0, 1.0,
        ]
        lo_k, hi_k = self.native_pure.curve_bounding_box(4, kknots, kcvs, False)
        for got, want in zip((*lo_k, *hi_k), (0.0, 0.0, 0.0, 4.0, 5.0, 1.0)):
            self.assertAlmostEqual(got, want, places=12)

    def test_native_pure_curve_bounding_box_refuses_missing_library_and_bad_input(self):
        knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
        cvs = [0.0, 0.0, 0.0, 1.0, 2.0, 6.0, 0.0, 1.0, 5.0, -4.0, 0.0, 1.0, 8.0, 0.0, 0.0, 1.0]

        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(os.environ, NARWHAL_PURE_CORE=str(Path(tmp) / "missing_lib")):
                self.native_pure._reset_for_tests()
                with self.assertRaises(self.native_pure.NativePureError):
                    self.native_pure.curve_bounding_box(4, knots, cvs, False)

        self.native_pure._reset_for_tests()
        with self.assertRaises(ValueError):
            self.native_pure.curve_bounding_box(4, knots, [0.0, 1.0, 2.0], False)
        with self.assertRaises(ValueError):
            self.native_pure.curve_bounding_box(1, knots, cvs, False)

    def test_analysis_bounding_box_raises_named_error_on_master_tight_bbox_failure(self):
        class FakePoint3d:
            def __init__(self, x, y, z):
                self.X, self.Y, self.Z = x, y, z

        class FakeCurve:
            def __init__(self):
                self.Order = 4
                self.IsRational = False
                self.Knots = types.SimpleNamespace(ToList=lambda: [0.0, 0.0, 0.0, 1.0, 1.0, 1.0])
                self.Points = [
                    types.SimpleNamespace(X=0.0, Y=0.0, Z=0.0, W=1.0),
                    types.SimpleNamespace(X=2.0, Y=6.0, Z=0.0, W=1.0),
                    types.SimpleNamespace(X=5.0, Y=-4.0, Z=0.0, W=1.0),
                    types.SimpleNamespace(X=8.0, Y=0.0, Z=0.0, W=1.0),
                ]

        class FakeBrep:
            def GetBoundingBox(self):
                raise AssertionError("proxy GetBoundingBox must not be called when master tight_bbox fails")

        fake_r3 = types.ModuleType("rhino3dm")
        fake_r3.Point3d = FakePoint3d
        fake_r3.Curve = FakeCurve
        fake_r3.Brep = FakeBrep

        class FailingBackend:
            @staticmethod
            def tight_bbox(_shape):
                raise RuntimeError("simulated OCCT tight_bbox failure")

        with patch.dict(sys.modules, {"rhino3dm": fake_r3}):
            # Master Brep whose tight_bbox raises MUST raise TightBoundingBoxError, never proxy box.
            with patch.object(self.analysis, "occt_shape_of", return_value=object()), \
                    patch.object(self.analysis, "_kernel_mods", return_value=(object(), FailingBackend)):
                with self.assertRaisesRegex(
                    self.analysis.TightBoundingBoxError,
                    "simulated OCCT tight_bbox failure",
                ):
                    self.analysis.bounding_box(FakeBrep())

            # Curve routes directly through analysis.bounding_box -> native_pure.curve_bounding_box.
            before = self.native_pure._native_curve_bbox_calls
            lo, hi = self.analysis.bounding_box(FakeCurve())
            self.assertEqual(self.native_pure._native_curve_bbox_calls, before + 1)
            self.assertAlmostEqual(lo.X, 0.0, places=12)
            self.assertAlmostEqual(hi.X, 8.0, places=12)
            self.assertGreater(lo.Y, -1.0)
            self.assertLess(hi.Y, 2.0)


class BoundingBoxFailureRefusalTests(unittest.TestCase):
    """Stubbed host-command refusal checks runnable with or without rhino3dm."""

    def _load_commands(self):
        saved_mods, saved_pkg = sys.modules.copy(), dict(sys.modules["narwhal3d"].__dict__)
        self.addCleanup(lambda: (
            sys.modules.clear(), sys.modules.update(saved_mods),
            sys.modules["narwhal3d"].__dict__.clear(), sys.modules["narwhal3d"].__dict__.update(saved_pkg),
        ))
        no_fb = type("_NoFallback", (), {
            "GetBoundingBox": lambda self: (_ for _ in ()).throw(
                AssertionError("GetBoundingBox fallback must not be called")),
        })
        r3_stub = types.ModuleType("rhino3dm")
        for n in ("Point3d Vector3d Transform Curve Brep Surface Point Mesh SubD "
                  "GeometryBase File3dm Group Plane").split():
            setattr(r3_stub, n, type(n, (no_fb,), {}))
        r3_stub.ObjectMode = types.SimpleNamespace(Normal=0, Hidden=1, Locked=2)
        r3_stub.ObjectType = types.SimpleNamespace(AnyObject=0)
        sys.modules["rhino3dm"] = r3_stub

        specials = {
            "bridge": {"LOFT_STYLES": ("Normal",), "NonUniformTransformError": RuntimeError,
                       "transform_geometry": lambda g, _x: g, "note_display_changed": lambda _n: None},
            "kernel": {"DOCUMENT_FORM_KEY": "narwhal_document_form", "MESH_DERIVED": "mesh-derived"},
            "native_document_adapter": {"configured": lambda: False},
            "selection_state": {k: (lambda *_a, **_kw: []) for k in (
                "begin_command", "selection_changed", "last_created", "record_created",
                "remove_created", "snapshot_created", "restore_created", "last_batch", "previous_selection")},
            "state": {"app_state": types.SimpleNamespace(log=lambda *_a, **_kw: None)},
            "gumball": {"MODES": ()}, "model": {"NarwhalModel": object},
            "undo": {"UndoStack": object}, "user_text": {"KEYS": ()},
        }
        for n in ("bridge kernel native_document_adapter selection_state curve_inputs coil conics catenary "
                  "tween handlecurve gumball native_metadata native_revolve model undo divide project extend "
                  "trim offset intersect fillet blend curve_bool planar_area user_text nearest named_cplanes "
                  "layer_states alias_table document_clipboard state surface_commands solid_commands "
                  "display_commands import_commands subd_commands mesh_commands drafting_commands "
                  "render_commands annotation_commands").split():
            m = types.ModuleType(f"narwhal3d.{n}")
            for k, v in specials.get(n, {}).items():
                setattr(m, k, v)
            sys.modules[f"narwhal3d.{n}"] = m
            setattr(sys.modules["narwhal3d"], n, m)
        loaded = {}
        for n in ("cplane coords options grid_settings osnap nurbs_data native_pure analysis bounding_boxes "
                  "native_document_session native_command native_transform_normal commands").split():
            spec = importlib.util.spec_from_file_location(f"narwhal3d.{n}", ROOT / f"narwhal3d/{n}.py")
            mod = importlib.util.module_from_spec(spec)
            sys.modules[f"narwhal3d.{n}"] = mod
            setattr(sys.modules["narwhal3d"], n, mod)
            spec.loader.exec_module(mod)
            loaded[n] = mod
        return loaded, r3_stub

    @staticmethod
    def _ctx(loaded, names, r3_stub):
        objs = [types.SimpleNamespace(Attributes=types.SimpleNamespace(Name=nm, Id=i, GetGroupList2=lambda: []),
                                    Geometry=r3_stub.Brep()) for i, nm in enumerate(names, 1)]
        undo = []
        return types.SimpleNamespace(
            undo_changes=undo,
            model=types.SimpleNamespace(file=types.SimpleNamespace(Objects=objs, Groups=[]),
                                        object_registry_revision=lambda: {"revision": 1, "owner": 1},
                                        snapshot=lambda: None),
            selected_objects=lambda: [types.SimpleNamespace(name=o.Attributes.Name) for o in objs],
            geom_by_name=lambda n: next((o.Geometry for o in objs if o.Attributes.Name.lower() == n.lower()), None),
            note_change=lambda label=None: undo.append(label),
            active_cplane=lambda: loaded["cplane"].CPlane(),
        )

    def test_commands_refuse_tight_bbox_failures_without_fallback(self):
        loaded, r3_stub = self._load_commands()
        analysis_mod, cmds, native_cmd = loaded["analysis"], loaded["commands"], loaded["native_command"]
        boom = analysis_mod.TightBoundingBoxError("simulated tight_bbox failure")
        failing_backend = types.SimpleNamespace(tight_bbox=lambda _s: (_ for _ in ()).throw(RuntimeError("occt boom")))

        for cls in (cmds.MoveCmd, cmds.CopyCmd, cmds.ScaleCmd, cmds.Scale1DCmd, cmds.Scale2DCmd):
            ctx = self._ctx(loaded, ["Obj"], r3_stub)
            with patch.object(analysis_mod, "occt_shape_of", return_value=object()), \
                    patch.object(analysis_mod, "_kernel_mods", return_value=(object(), failing_backend)):
                cmd = cls()
                cmd.begin(ctx)
                msg, done = cmd.feed("", ctx)
            self.assertTrue(done)
            self.assertRegex(msg, rf"{cls.name}:.*Obj.*occt boom")
            self.assertEqual(ctx.undo_changes, [])

        for cls in (cmds.MoveCmd, cmds.CopyCmd, cmds.ScaleCmd):
            closed = []
            session_cls = lambda *_a, _p=getattr(cls, "_FROM_PROMPT", "Base point"), **_kw: types.SimpleNamespace(
                first=types.SimpleNamespace(prompt=_p, transition=native_cmd.PROMPT, message=None),
                feed=lambda *_a, **_kw: (_ for _ in ()).throw(AssertionError("native feed must not run")),
                close=lambda: closed.append(True),
            )
            ctx = self._ctx(loaded, ["Obj"], r3_stub)
            with patch.object(sys.modules["narwhal3d.native_document_adapter"], "configured", return_value=True), \
                    patch.object(native_cmd, "Session", session_cls), \
                    patch.object(analysis_mod, "bounding_box", side_effect=boom):
                cmd = cls()
                cmd.begin(ctx)
                msg, done = cmd.feed("", ctx)
            self.assertTrue(done)
            self.assertEqual(closed, [True])
            self.assertIsNone(cmd._native)
            self.assertRegex(msg, rf"{cls.name}:.*Obj.*simulated tight_bbox failure")

        with patch.object(analysis_mod, "bounding_box", side_effect=boom):
            for mode in ("Solids", "Curves"):
                ctx = self._ctx(loaded, ["BadBrep"], r3_stub)
                cmd = cmds.BoundingBoxCmd()
                cmd.opt["Output"] = mode
                msg, done = cmd.begin(ctx)
                self.assertTrue(done)
                self.assertRegex(msg, r"BoundingBox: BadBrep: tight bounding box failed")
                self.assertEqual(ctx.undo_changes, [])

            ctx_d = self._ctx(loaded, ["B1", "B2", "B3"], r3_stub)
            dcmd = cmds.DistributeCmd()
            dcmd.begin(ctx_d)
            msg_d, done_d = dcmd.feed("XAxis", ctx_d)
            self.assertTrue(done_d)
            self.assertRegex(msg_d, r"Distribute: B1: tight bounding box failed")
            self.assertEqual(ctx_d.undo_changes, [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
