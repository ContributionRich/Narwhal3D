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

    def test_segments_surfaces_native_preview_error_without_crashing(self):
        corners = [(0, 0, 0), (2, 0, 0), (2, 1, 0), (0, 1, 0)]
        edges = [(0, [corners[0], corners[1]]), (1, [corners[1], corners[2]]),
                 (2, [corners[2], corners[3]]), (3, [corners[3], corners[0]])]
        fake_geom = types.SimpleNamespace(
            Vertices=[types.SimpleNamespace(Location=types.SimpleNamespace(X=0.0, Y=0.0, Z=0.0))])
        fake_bridge = types.SimpleNamespace(
            subobject_parts=lambda _g: {"edges": edges, "vertices": list(enumerate(corners))})
        cmd = types.SimpleNamespace(opt={"BothSides": True})

        with patch.dict(sys.modules, {"narwhal3d.bridge": fake_bridge}):
            # Healthy call establishes baseline and clears any prior refusal.
            healthy = preview.segments(
                "extrudesrf", ["srf"], (9, 8, -3), cplane.WORLD_TOP,
                resolve=lambda _n: fake_geom, cmd=cmd)
            self.assertEqual(len(healthy), 12)
            self.assertIsNone(preview.last_preview_refusal())

            # 1. Missing library surfaces named refusal via segments + warning log.
            with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")), \
                 patch.dict(native._libs, clear=True):
                with self.assertLogs("narwhal3d.preview", level="WARNING") as cm:
                    out = preview.segments(
                        "extrudesrf", ["srf"], (9, 8, -3), cplane.WORLD_TOP,
                        resolve=lambda _n: fake_geom, cmd=cmd)
                self.assertEqual(out, [])
                refusal = preview.last_preview_refusal()
                self.assertIsNotNone(refusal)
                self.assertIn("extrudesrf", refusal)
                self.assertIn("missing or stale", refusal)
                self.assertTrue(any("extrudesrf" in msg for msg in cm.output))

            # 2. Ordinary empty stage clears prior refusal and stays distinguishable (None).
            empty = preview.segments(
                "extrudesrf", ["missing"], (9, 8, -3), cplane.WORLD_TOP,
                resolve=lambda _n: None, cmd=cmd)
            self.assertEqual(empty, [])
            self.assertIsNone(preview.last_preview_refusal())

            # 3. Stale library (ABI mismatch) surfaces named refusal through segments.
            stale = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 999)
            with patch.dict(native._libs, clear=True), \
                 patch.object(native.C, "CDLL", return_value=stale):
                with self.assertLogs("narwhal3d.preview", level="WARNING") as cm:
                    out = preview.segments(
                        "extrudesrf", ["srf"], (9, 8, -3), cplane.WORLD_TOP,
                        resolve=lambda _n: fake_geom, cmd=cmd)
                self.assertEqual(out, [])
                refusal = preview.last_preview_refusal()
                self.assertIsNotNone(refusal)
                self.assertIn("extrudesrf", refusal)
                self.assertIn("ABI version mismatch", refusal)
                self.assertTrue(any("extrudesrf" in msg for msg in cm.output))

            # 4. Malformed native reply (bad protocol status) surfaces named refusal through segments.
            with patch.object(native, "_bind", return_value=lambda *a: -1):
                with self.assertLogs("narwhal3d.preview", level="WARNING") as cm:
                    out = preview.segments(
                        "extrudesrf", ["srf"], (9, 8, -3), cplane.WORLD_TOP,
                        resolve=lambda _n: fake_geom, cmd=cmd)
                self.assertEqual(out, [])
                refusal = preview.last_preview_refusal()
                self.assertIsNotNone(refusal)
                self.assertIn("extrudesrf", refusal)
                self.assertIn("protocol status -1", refusal)
                self.assertTrue(any("extrudesrf" in msg for msg in cm.output))

            # 5. Subsequent healthy call succeeds and clears refusal.
            recovered = preview.segments(
                "extrudesrf", ["srf"], (9, 8, -3), cplane.WORLD_TOP,
                resolve=lambda _n: fake_geom, cmd=cmd)
            self.assertEqual(len(recovered), 12)
            self.assertIsNone(preview.last_preview_refusal())
    def test_truncatedcone_native_input_refusal_remains_visible(self):
        args = [(0., 0., 0.), float("nan")]
        cursor = (0., 0., 4.)
        with self.assertRaises(native.PreviewInputError):
            preview.preview_truncatedcone(args, cursor, cplane.WORLD_TOP)
        with self.assertLogs("narwhal3d.preview", level="WARNING"):
            self.assertEqual(preview.segments("truncatedcone", args, cursor, cplane.WORLD_TOP), [])
        self.assertIn("truncatedcone", preview.last_preview_refusal() or "")
        self.assertIn("refused", preview.last_preview_refusal() or "")
        self.assertEqual(preview.segments("truncatedcone", [], cursor, cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())
        self.assertTrue(preview.segments("truncatedcone", [(0., 0., 0.), 3.], cursor, cplane.WORLD_TOP))
        self.assertIsNone(preview.last_preview_refusal())

    def test_truncatedcone_through_segments_and_refusal_boundary(self):
        # 1. Valid stage 2 and stage 3 calls through preview.segments leave refusal None.
        calls_before = native._native_calls
        rows2 = preview.segments("truncatedcone", [(0, 0, 0), 3.0], (0, 0, 4), cplane.WORLD_TOP)
        self.assertEqual(native._native_calls, calls_before + 1)
        self.assertEqual(len(rows2), 5)
        self.assertIsNone(preview.last_preview_refusal())

        rows3 = preview.segments("truncatedcone", [(0, 0, 0), 3.0, -4.0], (1, 0, -4), cplane.WORLD_TOP)
        self.assertEqual(len(rows3), 6)
        self.assertEqual(rows3[2], [(3.0, 0.0, 0.0), (1.0, 0.0, -4.0)])
        self.assertIsNone(preview.last_preview_refusal())

        # 2. Ordinary empty stages return [] with last_preview_refusal() == None.
        self.assertEqual(preview.segments("truncatedcone", [], (1, 0, 0), cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())
        self.assertEqual(
            preview.segments("truncatedcone", [(0, 0, 0)], (0, 0, 0), cplane.WORLD_TOP),
            [],
        )
        self.assertIsNone(preview.last_preview_refusal())

        # 3. Missing required library through preview.segments returns [] (command-safe)
        #    and surfaces a named refusal + warning log instead of masquerading as empty.
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")):
            with self.assertLogs("narwhal3d.preview", level="WARNING") as cm:
                got = preview.segments("truncatedcone", [(0, 0, 0), 3.0], (0, 0, 4), cplane.WORLD_TOP)
        self.assertEqual(got, [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("truncatedcone", refusal)
        self.assertIn("missing or stale", refusal)
        self.assertTrue(any("truncatedcone" in line for line in cm.output))

        # 4. Stale ABI version through preview.segments surfaces a named refusal.
        fake = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 999)
        with patch.dict(native._libs, clear=True), patch.object(native.C, "CDLL", return_value=fake):
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                got = preview.segments("truncatedcone", [(0, 0, 0), 3.0], (0, 0, 4), cplane.WORLD_TOP)
        self.assertEqual(got, [])
        self.assertIn("ABI version mismatch", preview.last_preview_refusal() or "")

        # 5. Malformed native reply (bad status / invalid metadata) through preview.segments.
        with patch.object(native, "_bind", return_value=lambda *a: -1):
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                got = preview.segments("truncatedcone", [(0, 0, 0), 3.0], (0, 0, 4), cplane.WORLD_TOP)
        self.assertEqual(got, [])
        self.assertIn("protocol status -1", preview.last_preview_refusal() or "")

        def bad_meta(*args):
            meta = C.cast(args[-1], C.POINTER(native._M3)).contents
            meta.rows = 99
            return 0

        with patch.object(native, "_bind", return_value=bad_meta):
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                got = preview.segments("truncatedcone", [(0, 0, 0), 3.0], (0, 0, 4), cplane.WORLD_TOP)
        self.assertEqual(got, [])
        self.assertIn("invalid output metadata", preview.last_preview_refusal() or "")

        # 6. Subsequent ordinary empty or valid call resets last_preview_refusal() to None.
        self.assertEqual(preview.segments("truncatedcone", [], (1, 0, 0), cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())

    def test_rotate3d_through_segments_refusal_boundary(self):
        # PR 895 regression: the required-native
        # Rotate3D route must never be indistinguishable from an ordinary empty
        # stage. With the library unavailable, segments() stays command-safe
        # ([]), records the named refusal and logs a WARNING; a healthy call
        # through the real library then clears the refusal again.
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-rotate3d-library")), \
             patch.dict(native._libs, clear=True):
            with self.assertLogs("narwhal3d.preview", level="WARNING") as cm:
                got = preview.segments("Rotate3D", [(0, 0, 0)], (0, 1, 0), cplane.WORLD_TOP)
        self.assertEqual(got, [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("rotate3d", refusal)
        self.assertIn("missing or stale", refusal)
        self.assertTrue(any("rotate3d" in line for line in cm.output))
        self.assertTrue(preview.segments("Rotate3D", [(0, 0, 0), (1, 0, 0)], (0, 1, 0), cplane.WORLD_TOP))
        self.assertIsNone(preview.last_preview_refusal())

    def test_catenary_through_segments_refusal_boundary(self):
        # PR 897 regression: the required-native
        # Catenary sag route keeps the same named-refusal + WARNING contract;
        # the retired Python sag solver may never return as a silent empty stage.
        pts = [(-5, 0, 0), (5, 0, 0), (0, -1, 0)]
        cursor = (0, -2, 0)
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-catenary-library")), \
             patch.dict(native._libs, clear=True):
            with self.assertLogs("narwhal3d.preview", level="WARNING") as cm:
                got = preview.segments("Catenary", pts, cursor, cplane.WORLD_TOP)
        self.assertEqual(got, [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("catenary", refusal)
        self.assertIn("missing or stale", refusal)
        self.assertTrue(any("catenary" in line for line in cm.output))
        self.assertTrue(preview.segments("Catenary", pts, cursor, cplane.WORLD_TOP))
        self.assertIsNone(preview.last_preview_refusal())

    def test_segments_surfaces_curve_native_refusals_without_breaking_command(self):
        plane = cplane.WORLD_TOP
        cursor = (0., 0., 4.)
        args = [(0., 0., 0.), (1., 0., 0.)]
        # Missing required native library on the actual segments route: the refusal
        # must stay visible and must never masquerade as an ordinary empty stage.
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")):
            with self.assertRaises(native.NativePreviewError):
                preview.preview_curve(args, cursor, plane)
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                self.assertEqual(preview.segments("curve", args, cursor, plane), [])
            refusal = preview.last_preview_refusal() or ""
            self.assertIn("curve", refusal)
            self.assertIn("missing or stale", refusal)
            # A cosmetic unknown command still draws nothing and clears the state.
            self.assertEqual(preview.segments("definitely-no-such-preview", args, cursor, plane), [])
            self.assertIsNone(preview.last_preview_refusal())
        # Real library: a native input refusal stays visible; a legitimate empty
        # stage stays silent; a valid stage recovers and clears the state.
        nan_args = [(float("nan"), 0., 0.), (1., 0., 0.)]
        with self.assertRaises(native.PreviewInputError):
            preview.preview_curve(nan_args, cursor, plane)
        with self.assertLogs("narwhal3d.preview", level="WARNING"):
            self.assertEqual(preview.segments("curve", nan_args, cursor, plane), [])
        refusal = preview.last_preview_refusal() or ""
        self.assertIn("curve", refusal)
        self.assertIn("refused", refusal)
        self.assertEqual(preview.segments("curve", [], cursor, plane), [])
        self.assertIsNone(preview.last_preview_refusal())
        before = native._native_calls
        rows = preview.segments("curve", args, cursor, plane)
        self.assertEqual(native._native_calls, before + 1)
        self.assertTrue(rows)
        self.assertIsNone(preview.last_preview_refusal())


    def test_segments_surfaces_pyramid_native_refusals_without_breaking_command(self):
        plane = cplane.WORLD_TOP
        cursor = (0., 0., 4.)
        args = [(0., 0., 0.), (1., 0., 0.)]
        nan_args = [(float("nan"), 0., 0.), (1., 0., 0.)]
        # Missing required native library on the actual segments route: the refusal
        # must stay visible and must never masquerade as an ordinary empty stage.
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")):
            with self.assertRaises(native.NativePreviewError):
                preview.preview_pyramid([(0., 0., 0.)], cursor, plane)
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                self.assertEqual(preview.segments("pyramid", [(0., 0., 0.)], cursor, plane), [])
            refusal = preview.last_preview_refusal() or ""
            self.assertIn("pyramid", refusal)
            self.assertIn("missing or stale", refusal)
            # A cosmetic unknown command still draws nothing and clears the state.
            self.assertEqual(preview.segments("definitely-no-such-preview", args, cursor, plane), [])
            self.assertIsNone(preview.last_preview_refusal())
        # Real library: a native input refusal stays visible; a legitimate empty
        # stage stays silent; a valid stage recovers and clears the state.
        with self.assertRaises(native.PreviewInputError):
            preview.preview_pyramid([(float("nan"), 0., 0.)], cursor, plane)
        with self.assertLogs("narwhal3d.preview", level="WARNING"):
            self.assertEqual(preview.segments("pyramid", [(float("nan"), 0., 0.)], cursor, plane), [])
        refusal = preview.last_preview_refusal() or ""
        self.assertIn("pyramid", refusal)
        self.assertIn("refused", refusal)
        self.assertEqual(preview.segments("pyramid", [], cursor, plane), [])
        self.assertIsNone(preview.last_preview_refusal())
        before = native._native_calls
        rows = preview.segments("pyramid", [(0., 0., 0.), 2.0], cursor, plane)
        self.assertEqual(native._native_calls, before + 1)
        self.assertTrue(rows)
        self.assertIsNone(preview.last_preview_refusal())


    def test_segments_surfaces_tube_native_refusals_without_breaking_command(self):
        plane = cplane.WORLD_TOP
        cursor = (0., 0., 4.)
        args = [(0., 0., 0.), (1., 0., 0.)]
        nan_args = [(float("nan"), 0., 0.), (1., 0., 0.)]
        # Missing required native library on the actual segments route: the refusal
        # must stay visible and must never masquerade as an ordinary empty stage.
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")):
            with self.assertRaises(native.NativePreviewError):
                preview.preview_tube([(0., 0., 0.)], cursor, plane)
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                self.assertEqual(preview.segments("tube", [(0., 0., 0.)], cursor, plane), [])
            refusal = preview.last_preview_refusal() or ""
            self.assertIn("tube", refusal)
            self.assertIn("missing or stale", refusal)
            # A cosmetic unknown command still draws nothing and clears the state.
            self.assertEqual(preview.segments("definitely-no-such-preview", args, cursor, plane), [])
            self.assertIsNone(preview.last_preview_refusal())
        # Real library: a native input refusal stays visible; a legitimate empty
        # stage stays silent; a valid stage recovers and clears the state.
        with self.assertRaises(native.PreviewInputError):
            preview.preview_tube([(float("nan"), 0., 0.)], cursor, plane)
        with self.assertLogs("narwhal3d.preview", level="WARNING"):
            self.assertEqual(preview.segments("tube", [(float("nan"), 0., 0.)], cursor, plane), [])
        refusal = preview.last_preview_refusal() or ""
        self.assertIn("tube", refusal)
        self.assertIn("refused", refusal)
        self.assertEqual(preview.segments("tube", [], cursor, plane), [])
        self.assertIsNone(preview.last_preview_refusal())
        before = native._native_calls
        rows = preview.segments("tube", [(0., 0., 0.)], cursor, plane)
        self.assertEqual(native._native_calls, before + 1)
        self.assertTrue(rows)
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

    def test_segments_surfaces_native_preview_refusal_without_breaking_command(self):
        a, d = (1.0, 2.0, 3.0), (1.0, 7.0, 4.0)

        # Ordinary empty stage produces [] with no refusal.
        self.assertEqual(preview.segments("srfpt", [], d, cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())

        # Missing native library through segments(): returns [] safely, logs warning, records refusal.
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-srfpt-library")):
            with self.assertLogs("narwhal3d.preview", level="WARNING") as logs:
                self.assertEqual(preview.segments("srfpt", [a], d, cplane.WORLD_TOP), [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("srfpt", refusal)
        self.assertIn("NativePreviewError", refusal)
        self.assertIn("missing or stale", refusal)
        self.assertTrue(any("srfpt" in msg and "NativePreviewError" in msg for msg in logs.output))

        # Stale native library (ABI mismatch or missing srfpt export) through segments().
        fake_stale = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 999)
        with patch.dict(native._libs, clear=True), patch.object(native.C, "CDLL", return_value=fake_stale):
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                self.assertEqual(preview.segments("srfpt", [a], d, cplane.WORLD_TOP), [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("srfpt", refusal)
        self.assertIn("NativePreviewError", refusal)

        # Malformed protocol status (-1) through segments().
        with patch.object(native, "_bind", return_value=lambda *args: -1):
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                self.assertEqual(preview.segments("srfpt", [a], d, cplane.WORLD_TOP), [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("srfpt", refusal)
        self.assertIn("status -1", refusal)

        # Malformed output metadata through segments().
        def bad_meta(*args):
            meta = C.cast(args[-1], C.POINTER(native._M3)).contents
            meta.rows = 2
            meta.values = 6
            meta.offsets_len = 2
            return 0

        with patch.object(native, "_bind", return_value=bad_meta):
            with self.assertLogs("narwhal3d.preview", level="WARNING"):
                self.assertEqual(preview.segments("srfpt", [a], d, cplane.WORLD_TOP), [])
        refusal = preview.last_preview_refusal()
        self.assertIsNotNone(refusal)
        self.assertIn("srfpt", refusal)
        self.assertIn("invalid output metadata", refusal)

        # Subsequent healthy stage clears last_preview_refusal() back to None.
        self.assertEqual(preview.segments("srfpt", [], d, cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())

    def test_torus_segments_empty_vs_native_failure_diagnostic(self):
        # Ordinary empty stages return [] with no refusal recorded.
        self.assertEqual(preview.segments("torus", [], (4, 0, 0), cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())
        self.assertEqual(preview.segments("torus", [(0, 0, 0)], (0, 0, 0), cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())

        # Active stage succeeds through segments and leaves refusal cleared.
        rows = preview.segments("torus", [(0, 0, 0), 3.0], (4, 0, 0), cplane.WORLD_TOP)
        self.assertEqual(len(rows), 9)
        self.assertIsNone(preview.last_preview_refusal())

        # Missing library: direct wrapper raises NativePreviewError; production dispatcher
        # preserves command safety by returning [] while surfacing a named refusal & warning.
        with patch.dict(native._libs, clear=True), \
                patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-torus-library")):
            with self.assertRaises(native.NativePreviewError):
                preview.preview_torus([(0, 0, 0), 3.0], (4, 0, 0), cplane.WORLD_TOP)
            with self.assertLogs("narwhal3d.preview", level=logging.WARNING) as cm:
                self.assertEqual(
                    preview.segments("torus", [(0, 0, 0), 3.0], (4, 0, 0), cplane.WORLD_TOP),
                    [],
                )
            refusal = preview.last_preview_refusal()
            self.assertIsNotNone(refusal)
            self.assertIn("torus", refusal)
            self.assertIn("NativePreviewError", refusal)
            self.assertTrue(any("NativePreviewError" in msg for msg in cm.output))

        # Stale library / ABI mismatch through segments.
        stale = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda: 999)
        with patch.dict(native._libs, clear=True), \
                patch.object(native.C, "CDLL", return_value=stale):
            with self.assertLogs("narwhal3d.preview", level=logging.WARNING) as cm:
                self.assertEqual(
                    preview.segments("torus", [(0, 0, 0), 3.0], (4, 0, 0), cplane.WORLD_TOP),
                    [],
                )
            self.assertIn("NativePreviewError", preview.last_preview_refusal() or "")
            self.assertTrue(any("NativePreviewError" in msg for msg in cm.output))

        # Malformed native reply (bad status / invalid metadata) through segments.
        with patch.object(native, "_bind", return_value=lambda *a: -1):
            with self.assertLogs("narwhal3d.preview", level=logging.WARNING):
                self.assertEqual(
                    preview.segments("torus", [(0, 0, 0), 3.0], (4, 0, 0), cplane.WORLD_TOP),
                    [],
                )
            self.assertIn("NativePreviewError", preview.last_preview_refusal() or "")

        def bad_torus_meta(*args):
            meta = C.cast(args[-1], C.POINTER(native._M2)).contents
            meta.rows = 10
            return 0

        with patch.object(native, "_bind", return_value=bad_torus_meta):
            with self.assertLogs("narwhal3d.preview", level=logging.WARNING):
                self.assertEqual(
                    preview.segments("torus", [(0, 0, 0), 3.0], (4, 0, 0), cplane.WORLD_TOP),
                    [],
                )
            self.assertIn("NativePreviewError", preview.last_preview_refusal() or "")

        # Subsequent ordinary empty stage clears the earlier refusal.
        self.assertEqual(preview.segments("torus", [], (4, 0, 0), cplane.WORLD_TOP), [])
        self.assertIsNone(preview.last_preview_refusal())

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

    def test_cone_segments_surfaces_native_failure_without_crashing(self):
        records = []

        class Grab(logging.Handler):
            def emit(self, record):
                records.append(record.getMessage())

        logger = logging.getLogger("narwhal3d.preview")
        handler = Grab()
        logger.addHandler(handler)
        try:
            # Missing library through production segments() dispatcher.
            with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "no-preview24-library")):
                self.assertEqual(
                    preview.segments("cone", [(0.0, 0.0, 0.0)], (0.0, 2.0, 0.0), cplane.WORLD_TOP),
                    [],
                )
            refusal = preview.last_preview_refusal()
            self.assertIsNotNone(refusal)
            self.assertIn("NativePreviewError", refusal)
            self.assertIn("missing or stale", refusal)
            self.assertTrue(any("NativePreviewError" in m for m in records))

            # Ordinary empty stage clears the previous refusal.
            self.assertEqual(
                preview.segments("cone", [], (0.0, 2.0, 0.0), cplane.WORLD_TOP),
                [],
            )
            self.assertIsNone(preview.last_preview_refusal())

            # Protocol error status from native cone binding through segments().
            with patch.object(native, "_bind", return_value=lambda *a: -1):
                self.assertEqual(
                    preview.segments("cone", [(0.0, 0.0, 0.0), 2.0], (3.0, 0.0, 4.0), cplane.WORLD_TOP),
                    [],
                )
            refusal = preview.last_preview_refusal()
            self.assertIsNotNone(refusal)
            self.assertIn("NativePreviewError", refusal)
            self.assertIn("status -1", refusal)

            # Malformed metadata reply through segments().
            def bad_meta(*args):
                meta = C.cast(args[-1], C.POINTER(native._MCone)).contents
                meta.rows = 99
                return -3

            with patch.object(native, "_bind", return_value=bad_meta):
                self.assertEqual(
                    preview.segments("cone", [(0.0, 0.0, 0.0)], (0.0, 2.0, 0.0), cplane.WORLD_TOP),
                    [],
                )
            refusal = preview.last_preview_refusal()
            self.assertIsNotNone(refusal)
            self.assertIn("NativePreviewError", refusal)
            self.assertIn("native cone preview returned invalid size metadata", refusal)

            # Input error through segments() also records a named diagnostic and clears on next empty call.
            self.assertEqual(
                preview.segments("cone", [(0.0, 0.0, 0.0)], (float("nan"), 0.0, 0.0), cplane.WORLD_TOP),
                [],
            )
            refusal = preview.last_preview_refusal()
            self.assertIsNotNone(refusal)
            self.assertIn("PreviewInputError", refusal)

            self.assertEqual(
                preview.segments("cone", [(0.0, 0.0, 0.0)], (0.0, 0.0, 0.0), cplane.WORLD_TOP),
                [],
            )
            self.assertIsNone(preview.last_preview_refusal())
        finally:
            logger.removeHandler(handler)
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


if __name__ == "__main__":
    unittest.main()
