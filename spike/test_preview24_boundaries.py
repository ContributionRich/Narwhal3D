#!/usr/bin/env python3
"""Preview24 host/caller boundaries (full 818-row C-ABI corpus lives in preview24_golden.rs)."""
import ctypes as C
import logging
import os
from pathlib import Path
import struct
import sys
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules["narwhal3d"] = pkg
from narwhal3d import native_preview as native, preview, cplane


def fixture_path():
    filename = ("preview24_windows_msvc.tsv" if sys.platform == "win32" else
                "preview24_linux.tsv")
    return ROOT / "native/pure_core/tests/data" / filename


def first_row_per_op():
    seen = {}
    for line in fixture_path().read_text().splitlines():
        op, n, flags, data, lengths, bits = line.split("\t")
        op_i = int(op)
        if op_i != 10 and op_i not in seen:
            seen[op_i] = (
                op_i, int(n), int(flags),
                [struct.unpack(">d", bytes.fromhex(v))[0] for v in data.split(",")],
                list(map(int, lengths.split(","))) if lengths else [],
                bits.split(",") if bits else [],
            )
            if len(seen) == 5:
                break
    return seen


def encoded(rows):
    return [struct.pack(">d", v).hex() for row in rows for p in row for v in p]


class PreviewBoundaries(unittest.TestCase):
    def test_public_wrappers_match_frozen_bits_smoke(self):
        rows_by_op = first_row_per_op()
        self.assertEqual(set(rows_by_op), {1, 2, 3, 4, 5})
        for op, n, flags, d, lengths, bits in rows_by_op.values():
            if op in (1, 2, 3):
                pl = types.SimpleNamespace(xaxis=d[3:6], yaxis=d[6:9])
                if op == 1:
                    rows = [preview.circle_polyline(pl, d[:3], d[9], n)]
                elif op == 2:
                    rows = [preview._ring(d[:3], d[3:6], d[6:9], d[9], n)]
                else:
                    rows = [preview.polygon_polyline(pl, d[:3], d[9], n, bool(flags), start_angle=d[10], direction=d[11])]
            elif op == 4:
                points = [d[:3], d[3:6], d[6:9]][:flags]
                rows = preview.preview_ellipse(points, d[9:12], cplane.WORLD_TOP)
            else:
                args = [d[:3], d[3:6], d[12]][:flags]
                rows = preview.preview_ellipsoid(args, d[6:9], types.SimpleNamespace(zaxis=d[9:12]))
            self.assertEqual(list(map(len, rows)), lengths)
            self.assertEqual(encoded(rows), bits)

    def test_custom_rectangle_callbacks_order_and_depth(self):
        class Plane:
            def __init__(self): self.calls = []
            def from_world(self, p):
                self.calls.append(("from", p))
                return (1, 2, 3) if p == "corner" else (4, 5, 6)
            def to_world(self, *p):
                self.calls.append(("to", p))
                return ("host", p)
        p = Plane()
        got = preview.rectangle_polyline(p, "corner", "opposite")
        wanted = [(1, 2, 3), (4, 2, 3), (4, 5, 3), (1, 5, 3), (1, 2, 3)]
        self.assertEqual(got, [("host", v) for v in wanted])
        self.assertEqual(p.calls, [("from", "corner"), ("from", "opposite")] + [("to", v) for v in wanted])

    def test_construction_line_pick_types_are_preserved(self):
        center, axis, cursor = [0, 0, 0], [3, 0, 0], [4, 0, 0]
        one = preview.preview_ellipse([center], cursor, cplane.WORLD_TOP)
        self.assertIs(one[0][1], cursor)
        two = preview.preview_ellipse([center, axis], cursor, cplane.WORLD_TOP)
        self.assertIs(two[1][1], cursor)
        solid = preview.preview_ellipsoid([center], cursor, None)
        self.assertIs(solid[0][0], center)
        self.assertIsInstance(solid[0][1], tuple)
        degenerate = preview.preview_ellipsoid([center, axis, 0], cursor, cplane.WORLD_TOP)
        self.assertIs(degenerate[0][0], center)
        self.assertIs(degenerate[0][1], axis)

    def test_no_document_geometry_dependency(self):
        before = native._native_calls
        preview.circle_polyline(cplane.WORLD_FRONT, (1, 2, 3), 2)
        self.assertEqual(native._native_calls, before + 1)
        self.assertNotIn("narwhal3d.bridge", sys.modules)

    def test_missing_and_stale_library_explicit(self):
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")):
            with self.assertRaises(native.NativePreviewError):
                native._sample(1, (0.0,) * 10, 4)
        for number in (1, 999):
            version = lambda: number
            fake = types.SimpleNamespace(narwhal_pure_core_abi_version=version)
            with patch.dict(native._libs, clear=True), patch.object(native.C, "CDLL", return_value=fake):
                with self.assertRaises(native.NativePreviewError):
                    native._sample(1, (0.0,) * 10, 4)

    def test_invalid_shape_nonfinite_and_overflow(self):
        for center, radius in [((0, 0), 2), ((float("nan"), 0, 0), 2), ((0, 0, 0), float("inf"))]:
            with self.assertRaises(native.PreviewInputError):
                preview.circle_polyline(cplane.WORLD_TOP, center, radius)
        with self.assertRaises(native.PreviewInputError):
            preview.circle_polyline(types.SimpleNamespace(xaxis=(1e308, 0, 0), yaxis=(0, 1, 0)), (0, 0, 0), 1e308)

    def test_segments_bound_before_allocation(self):
        for count in [0, -1, 100001, 1 << 100, 3.5]:
            with self.assertRaises(native.PreviewInputError):
                preview.circle_polyline(cplane.WORLD_TOP, (0, 0, 0), 2, count)

    def test_degenerate_polygons_and_empty_picks(self):
        self.assertEqual(preview.polygon_polyline(cplane.WORLD_TOP, (0, 0, 0), 2, 2), [])
        self.assertEqual(preview.preview_ellipse([], (0, 0, 0), cplane.WORLD_TOP), [])
        self.assertEqual(preview.preview_ellipsoid([], (0, 0, 0), cplane.WORLD_TOP), [])

    def test_bad_status_is_protocol_failure(self):
        with patch.object(native, "_native", return_value=lambda *a: -1):
            with self.assertRaises(native.NativePreviewError):
                preview.circle_polyline(cplane.WORLD_TOP, (0, 0, 0), 2)

    def test_bad_metadata_is_protocol_failure(self):
        def bad(*args):
            meta = C.cast(args[-1], C.POINTER(native.Metadata)).contents
            meta.rows = 4
            return 0
        with patch.object(native, "_native", return_value=bad):
            with self.assertRaises(native.NativePreviewError):
                preview.circle_polyline(cplane.WORLD_TOP, (0, 0, 0), 2)

    def test_extrudesrf_ctypes_route_and_protocol_bounds(self):
        corners = [(0, 0, 0), (2, 0, 0), (2, 1, 0), (0, 1, 0)]
        edges = [(0, [corners[0], corners[1]]), (1, [corners[1], corners[2]]),
                 (2, [corners[2], corners[3]]), (3, [corners[3], corners[0]])]
        fake_geom = types.SimpleNamespace(
            Vertices=[types.SimpleNamespace(Location=types.SimpleNamespace(X=0.0, Y=0.0, Z=0.0))])
        fake_bridge = types.SimpleNamespace(
            subobject_parts=lambda _g: {"edges": edges, "vertices": list(enumerate(corners))})
        cmd = types.SimpleNamespace(opt={"BothSides": True})
        before = native._native_calls
        with patch.dict(sys.modules, {"narwhal3d.bridge": fake_bridge}):
            rows = preview.preview_extrudesrf(["srf"], (9, 8, -3), cplane.WORLD_TOP, lambda _n: fake_geom, cmd=cmd)
        self.assertEqual(native._native_calls, before + 1)
        self.assertEqual(len(rows), 12)
        self.assertEqual(rows[0], [(0.0, 0.0, 3.0), (2.0, 0.0, 3.0)])
        self.assertEqual(rows[4], [(0.0, 0.0, -3.0), (2.0, 0.0, -3.0)])
        self.assertEqual(rows[8], [(0.0, 0.0, 3.0), (0.0, 0.0, -3.0)])
        for bad_rows, bad_values in ((native._EXTRUDESRF_MAX_ROWS + 1, 6), (1, native._EXTRUDESRF_MAX_VALUES + 3)):
            def oversize(*args, _r=bad_rows, _v=bad_values):
                m = C.cast(args[-1], C.POINTER(native._M2)).contents
                m.rows, m.values = _r, _v
                return -3
            with patch.object(native, "_bind", return_value=oversize):
                with self.assertRaises(native.NativePreviewError):
                    native.extrudesrf([[(0, 0, 0), (1, 0, 0)]], [(0, 0, 0)], (0, 0, 1), (0, 0, 0), (0, 0, 2))

    # One table drives the required-native refusal contract through the production
    # ``preview.segments`` route for every row-packet family: a healthy stage draws
    # with one native call, ordinary empty stages stay silent, and a missing library,
    # stale ABI, bad status, bad size/output metadata or native input refusal each
    # returns [] while recording and logging a named diagnostic, then recovers.
    NAN = float("nan")
    FAMILIES = (
        # name, family, healthy (args, cursor), rows, empty stages, nan (args, cursor), direct
        ("extrudesrf", "extrudesrf", (["srf"], (9, 8, -3)), 12, [(["missing"], (9, 8, -3))], None, None),
        ("truncatedcone", "truncatedcone", ([(0, 0, 0), 3.0], (0, 0, 4)), 5,
         [([], (1, 0, 0)), ([(0, 0, 0)], (0, 0, 0))], ([(0, 0, 0), NAN], (0, 0, 4)), "preview_truncatedcone"),
        ("Rotate3D", "rotate3d", ([(0, 0, 0), (1, 0, 0)], (0, 1, 0)), None, [([], (0, 1, 0))],
         ([(0, 0, 0), (1, 0, 0)], (0, NAN, 0)), "preview_rotate3d"),
        ("Catenary", "catenary", ([(-5, 0, 0), (5, 0, 0), (0, -1, 0)], (0, -2, 0)), None, [([], (0, -2, 0))],
         ([(-5, 0, 0), (5, 0, 0), (0, -1, 0)], (0, NAN, 0)), "preview_catenary"),
        ("curve", "curve", ([(0, 0, 0), (1, 0, 0)], (0, 0, 4)), None, [([], (0, 0, 4))],
         ([(NAN, 0, 0), (1, 0, 0)], (0, 0, 4)), "preview_curve"),
        ("interpcrv", "interpcrv", ([(0, 0, 0), (1, 1, 0), (2, 0, 0)], (3, 1, 0)), 1, [([], (3, 1, 0))],
         ([(0, 0, 0), (1, 1, 0), (2, 0, 0)], (NAN, 0, 0)), "preview_interpcrv"),
        ("pyramid", "pyramid", ([(0, 0, 0), 2.0], (0, 0, 4)), None, [([], (0, 0, 4))],
         ([(NAN, 0, 0)], (0, 0, 4)), "preview_pyramid"),
        ("tube", "tube", ([(0, 0, 0)], (0, 0, 4)), None, [([], (0, 0, 4))],
         ([(NAN, 0, 0)], (0, 0, 4)), "preview_tube"),
        ("srfpt", "srfpt", ([(1, 2, 3)], (1, 7, 4)), 1, [([], (1, 7, 4))],
         ([(1, 2, 3), (5, 2, 3), (5, 7, 3)], (1, NAN, 4)), "preview_srfpt"),
        ("torus", "torus", ([(0, 0, 0), 3.0], (4, 0, 0)), 9,
         [([], (4, 0, 0)), ([(0, 0, 0)], (0, 0, 0))], ([(0, 0, 0), NAN], (4, 0, 0)), "preview_torus"),
        ("cone", "cone", ([(0, 0, 0), 2.0], (3, 0, 4)), 5,
         [([], (3, 0, 4)), ([(0, 0, 0)], (0, 0, 0))], ([(0, 0, 0)], (NAN, 0, 0)), "preview_cone"),
        ("sphere", "sphere", ([(1, 2, 3), 2.0], (0, 0, 0)), 7,
         [([], (1, 2, 5)), ([(1, 2, 3)], (1, 2, 3))], ([(1, 2, 3), NAN], (0, 0, 0)), "preview_sphere"),
    )

    def _extrudesrf_world(self):
        corners = [(0, 0, 0), (2, 0, 0), (2, 1, 0), (0, 1, 0)]
        edges = [(i, [corners[i], corners[(i + 1) % 4]]) for i in range(4)]
        geom = types.SimpleNamespace(
            Vertices=[types.SimpleNamespace(Location=types.SimpleNamespace(X=0.0, Y=0.0, Z=0.0))])
        bridge = types.SimpleNamespace(
            subobject_parts=lambda _g: {"edges": edges, "vertices": list(enumerate(corners))})
        resolve = lambda n: geom if n == "srf" else None
        return patch.dict(sys.modules, {"narwhal3d.bridge": bridge}), resolve, types.SimpleNamespace(opt={"BothSides": True})

    def _refused(self, name, label, args, cursor, needles, kind="NativePreviewError", **kw):
        with self.assertLogs("narwhal3d.preview", level=logging.WARNING) as cm:
            self.assertEqual(preview.segments(name, args, cursor, cplane.WORLD_TOP, **kw), [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal, label)
        for needle in (label, kind) + tuple(needles):
            self.assertIn(needle, refusal)
        self.assertTrue(any(label in m and kind in m for m in cm.output), cm.output)

    def test_segments_named_refusal_contract_every_family(self):
        for name, family, (args, cursor), rows, empties, nan, direct in self.FAMILIES:
            with self.subTest(family=family):
                ctx, resolve, cmd = (self._extrudesrf_world() if family == "extrudesrf" else
                                     (patch.dict({}), None, None))
                kw = {"resolve": resolve, "cmd": cmd} if family == "extrudesrf" else {}
                label = name.lower()
                with ctx:
                    before = native._native_calls
                    healthy = preview.segments(name, args, cursor, cplane.WORLD_TOP, **kw)
                    self.assertEqual(native._native_calls, before + 1)
                    self.assertTrue(healthy)
                    if rows is not None:
                        self.assertEqual(len(healthy), rows)
                    self.assertIsNone(preview.last_preview_refusal())
                    with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / f"no-{family}-library")), \
                            patch.dict(native._libs, clear=True):
                        if direct:
                            with self.assertRaises(native.NativePreviewError):
                                getattr(preview, direct)(args, cursor, cplane.WORLD_TOP)
                        self._refused(name, label, args, cursor, ("missing or stale",), **kw)
                        self.assertEqual(preview.segments("definitely-no-such-preview", args, cursor,
                                                          cplane.WORLD_TOP), [])
                        self.assertIsNone(preview.last_preview_refusal())
                    for e_args, e_cursor in empties:
                        self.assertEqual(preview.segments(name, e_args, e_cursor, cplane.WORLD_TOP, **kw), [])
                        self.assertIsNone(preview.last_preview_refusal())
                    stale = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 999)
                    with patch.dict(native._libs, clear=True), patch.object(native.C, "CDLL", return_value=stale):
                        self._refused(name, label, args, cursor, ("ABI version mismatch",), **kw)
                    meta_cls = native._SIGS[family][2]

                    def bad(status):
                        def fn(*a):
                            meta = C.cast(a[-1], C.POINTER(meta_cls)).contents
                            meta.rows, meta.values = 99, 0
                            return status
                        return fn
                    for fake, needle in ((lambda *a: -1, "protocol status -1"),
                                         (bad(0), f"native {family} preview returned invalid output metadata"),
                                         (bad(-3), f"native {family} preview returned invalid size metadata")):
                        with patch.object(native, "_bind", return_value=fake):
                            self._refused(name, label, args, cursor, (needle,), **kw)
                    if nan is not None:
                        with self.assertRaises(native.PreviewInputError):
                            getattr(preview, direct)(nan[0], nan[1], cplane.WORLD_TOP)
                        self._refused(name, label, nan[0], nan[1], ("refused",), kind="PreviewInputError")
                    self.assertEqual(preview.segments(name, args, cursor, cplane.WORLD_TOP, **kw), healthy)
                    self.assertIsNone(preview.last_preview_refusal())

    def test_truncatedcone_stage3_reaches_rust(self):
        rows3 = preview.segments("truncatedcone", [(0, 0, 0), 3.0, -4.0], (1, 0, -4), cplane.WORLD_TOP)
        self.assertEqual(len(rows3), 6)
        self.assertEqual(rows3[2], [(3.0, 0.0, 0.0), (1.0, 0.0, -4.0)])
        self.assertIsNone(preview.last_preview_refusal())

    def test_srfpt_ctypes_route_and_fail_closed(self):
        a, b, c, d, e = (1.0, 2.0, 3.0), (5.0, 2.0, 3.0), (5.0, 7.0, 3.0), (1.0, 7.0, 4.0), (9.0, -4.0, 11.0)
        before = native._native_calls
        self.assertEqual(preview.segments("srfpt", [], d, cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())
        self.assertEqual(preview.segments("srfpt", [a], d, cplane.WORLD_TOP), [[a, d]])
        self.assertIsNone(preview.last_preview_refusal())
        self.assertEqual(preview.segments("srfpt", [a, b], d, cplane.WORLD_TOP), [[a, b, d, a]])
        self.assertEqual(preview.segments("srfpt", [a, b, c], d, cplane.WORLD_TOP), [[a, b, c, d, a]])
        self.assertEqual(preview.segments("srfpt", [a, b, c, e], d, cplane.WORLD_TOP), [[a, b, c, d, a]])
        self.assertEqual(native._native_calls, before + 5)
        with self.assertRaises(native.PreviewInputError):
            preview.preview_srfpt([a, b, c], (1.0, float("nan"), 4.0), cplane.WORLD_TOP)
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-srfpt-library")):
            with self.assertRaises(native.NativePreviewError):
                native._bind("srfpt")


    def test_cone_segments_happy_path_and_empty_stage_clear_refusal(self):
        # Stage 1: base circle (65 pts) + radius guide.
        s1 = preview.segments("cone", [(0.0, 0.0, 0.0)], (0.0, 2.0, 0.0), cplane.WORLD_TOP)
        self.assertEqual(len(s1), 2)
        self.assertEqual(len(s1[0]), 65)
        self.assertEqual(s1[1], [(0.0, 0.0, 0.0), (0.0, 2.0, 0.0)])
        self.assertIsNone(preview.last_preview_refusal())

        # Stage 2: explicit radius 2, cursor (3,0,4) -> Euclidean height 5, apex (0,0,5).
        s2 = preview.segments("cone", [(0.0, 0.0, 0.0), 2.0], (3.0, 0.0, 4.0), cplane.WORLD_TOP)
        self.assertEqual(len(s2), 5)
        self.assertEqual(s2[1], [(2.0, 0.0, 0.0), (0.0, 0.0, 5.0)])
        self.assertIsNone(preview.last_preview_refusal())

        # Ordinary empty stage: returns [] with no refusal.
        empty = preview.segments("cone", [], (3.0, 0.0, 4.0), cplane.WORLD_TOP)
        self.assertEqual(empty, [])
        self.assertIsNone(preview.last_preview_refusal())

    def test_extrudecrv_native_route_and_protocol_guards(self):
        rect = [(0.0, 0.0, 0.0), (2.0, 0.0, 0.0), (2.0, 1.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 0.0)]
        before = native._extrudecrv_calls
        rows = native.extrudecrv([rect], (0.0, 0.0, 0.0), (0.0, 0.0, 1.0), (8.0, 9.0, -2.0), both_sides=True)
        self.assertEqual(native._extrudecrv_calls, before + 1)
        self.assertEqual(len(rows), 8)
        self.assertEqual(rows[3], [(0.0, 0.0, 2.0), (0.0, 0.0, -2.0)])
        self.assertEqual(native.extrudecrv([], (0, 0, 0), (0, 0, 1), (0, 0, 2)), [])

        # Production preview_extrudecrv route (untapered) via ctypes with stubbed curve sampling.
        fake_bridge = types.SimpleNamespace(
            sample_curve_xyz=lambda _g, _n: list(rect),
            profile_normal=lambda _g: (0.0, 0.0, 1.0),
        )
        cmd = types.SimpleNamespace(opt={"BothSides": True})
        with patch.dict(sys.modules, {"narwhal3d.bridge": fake_bridge}), \
             patch.object(sys.modules["narwhal3d"], "bridge", fake_bridge, create=True):
            got = preview.preview_extrudecrv(["c1"], (8.0, 9.0, -2.0), cplane.WORLD_TOP,
                                           lambda n: object() if n == "c1" else None, cmd=cmd)
        self.assertEqual(got, rows)
        self.assertEqual(native._extrudecrv_calls, before + 3)

        # Protocol guards: excessive meta.rows / meta.values, pass-2 mismatch, non-monotonic offsets.
        def bad_meta(rows_val, values_val, status=-3):
            def _fn(*args):
                m = C.cast(args[-1], C.POINTER(native._M2)).contents
                m.rows, m.values = rows_val, values_val
                return status
            return _fn
        for bad in (bad_meta(native.MAX_EXTRUDECRV_ROWS + 1, 6),
                    bad_meta(1, native.MAX_EXTRUDECRV_VALUES + 3),
                    bad_meta(0, 3, status=0)):
            with patch.object(native, "_bind", return_value=bad):
                with self.assertRaises(native.NativePreviewError):
                    native.extrudecrv([rect], (0, 0, 0), (0, 0, 1), (0, 0, 2))

        calls = [0]
        def bad_pass2(*args):
            calls[0] += 1
            m = C.cast(args[-1], C.POINTER(native._M2)).contents
            if calls[0] == 1:
                m.rows, m.values = 2, 12
                return -3
            m.rows, m.values = 2, 12
            offs = C.cast(args[-3], C.POINTER(C.c_size_t))
            offs[0], offs[1], offs[2] = 0, 3, 2  # non-monotonic
            return 0
        with patch.object(native, "_bind", return_value=bad_pass2):
            with self.assertRaises(native.NativePreviewError):
                native.extrudecrv([rect], (0, 0, 0), (0, 0, 1), (0, 0, 2))

    def test_sphere_native_route(self):
        before = native._native_calls
        explicit = preview.segments("sphere", [(1, 2, 3), 2.0], (0, 0, 0), cplane.WORLD_TOP)
        self.assertEqual(native._native_calls, before + 1)
        self.assertEqual(len(explicit), 7)
        self.assertTrue(all(len(row) == 65 for row in explicit))
        self.assertEqual(explicit[0][0], (3.0, 2.0, 3.0))
        live = preview.segments("sphere", [(1, 2, 3)], (1, 2, 5), cplane.WORLD_TOP)
        self.assertEqual(live, explicit)
        self.assertEqual(preview.segments("sphere", [], (1, 2, 5), cplane.WORLD_TOP), [])
        self.assertEqual(preview.segments("sphere", [(1, 2, 3)], (1, 2, 3), cplane.WORLD_TOP), [])
        with self.assertRaises(native.PreviewInputError):
            preview.preview_sphere([(1, 2, 3), float("nan")], (0, 0, 0), cplane.WORLD_TOP)
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")):
            with self.assertRaises(native.NativePreviewError):
                native._bind("sphere")

    def test_picture_defining_corners_ctypes_route(self):
        frame = cplane.CPlane((10, 20, 30), (0, 1, 0), (0, 0, 1))
        expected = [[(12.0, 21.0, 31.0), (12.0, 24.0, 31.0), (12.0, 24.0, 35.0),
                     (12.0, 21.0, 35.0), (12.0, 21.0, 31.0)]]
        before = native._native_calls
        self.assertEqual(preview.segments("picture", ["photo.png"], (99, 24, 35), frame), [])
        self.assertEqual(preview.segments("picture", ["photo.png", (12, 21, 31)], (99, 24, 35), frame), expected)
        self.assertEqual(preview.segments("picture", ["photo.png", (12, 21, 31), (99, 24, 35)], (500, -400, 900), frame), expected)
        self.assertEqual(native._native_calls, before + 3)


    def test_generic_packet_dispatch_guards(self):
        # One shared row-packet protocol: an interior non-monotonic offset with a valid
        # end offset is refused by name, and the torus stage reaches Rust unchanged.
        def non_monotonic(*args):
            meta = C.cast(args[-1], C.POINTER(native._M2)).contents
            meta.rows, meta.values = 2, 6
            if not args[-3]:
                return -3
            offs = C.cast(args[-3], C.POINTER(C.c_size_t))
            offs[0], offs[1], offs[2] = 0, 3, 2
            return 0
        with patch.object(native, "_bind", return_value=non_monotonic):
            with self.assertRaisesRegex(native.NativePreviewError, "invalid row offsets"):
                native.revolve([(0, 0, 0)], (1, 0, 0))
        staged = native.torus([(0, 0, 0), 3.0, 0.5], (4, 0, 0), cplane.WORLD_TOP, 8)
        ring = native.torus([(0, 0, 0), 3.0], (4, 0, 0), cplane.WORLD_TOP, 8)
        self.assertEqual(len(staged), 9)
        self.assertTrue(staged != ring, "stage-3 minor radius must reach Rust")

    def test_interpcrv_native_route_and_through_points(self):
        before = native._native_calls
        self.assertEqual(preview.preview_interpcrv([], (3, 1, 0), cplane.WORLD_TOP), [])
        self.assertEqual(preview.preview_interpcrv([(0, 0, 0)], (3, 1, 0), cplane.WORLD_TOP),
                         [[(0.0, 0.0, 0.0), (3.0, 1.0, 0.0)]])
        picks = [(0, 0, 0), (1, 1, 0), (2, 0, 0)]
        rows = preview.preview_interpcrv(picks, (3, 1, 0), cplane.WORLD_FRONT)
        self.assertEqual(len(rows), 1)
        self.assertEqual(len(rows[0]), 73)
        for idx, target in ((0, (0, 0, 0)), (24, (1, 1, 0)), (48, (2, 0, 0)), (72, (3, 1, 0))):
            self.assertTrue(all(abs(a - b) <= 1e-12 for a, b in zip(rows[0][idx], target)))
        dup = preview.preview_interpcrv(picks, (2, 0, 0), cplane.WORLD_TOP)
        self.assertEqual(len(dup), 1)
        self.assertEqual(len(dup[0]), 49)
        self.assertEqual(native._native_calls, before + 4)
        self.assertNotIn("narwhal3d.bridge", sys.modules)
        for bad_args, bad_cur in (
            ([(0, 0, 0), (0, 0, 0)], (1, 0, 0)),
            ([(float("nan"), 0, 0)], (1, 0, 0)),
            ([], (float("nan"), 0, 0)),
        ):
            with self.assertRaises(native.PreviewInputError):
                preview.preview_interpcrv(bad_args, bad_cur, cplane.WORLD_TOP)


if __name__ == "__main__":
    unittest.main()
