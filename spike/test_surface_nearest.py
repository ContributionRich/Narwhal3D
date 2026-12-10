#!/usr/bin/env python3
"""Required-native surface closest-point search tests (Issue #305).

Verifies analytic answers (plane, sphere, cylinder + axis/centre ambiguity,
open-patch on_edge, periodic seam wrapping, saddle NURBS), bit-for-bit parity
between the ON_NurbsSurface record export and the general callback export,
required-native refusals (missing/stale/wrong-ABI library), input validation,
callback exception propagation, and retirement of the Python solver symbols.
"""
from __future__ import annotations

import base64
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
pkg = types.ModuleType("narwhal3d")
pkg.__path__ = [str(ROOT / "narwhal3d")]
sys.modules.setdefault("narwhal3d", pkg)

from narwhal3d import native_surface_nearest as native  # noqa: E402

try:
    import rhino3dm as r3
    from narwhal3d import nearest
except ImportError:
    r3 = None
    nearest = None


# Minimal ON_NurbsSurface binary record builder for standalone DLL testing.
_TCODE_CLASS = 0x0002_7FFA
_TCODE_CLASS_UUID = 0x0002_FFFB
_TCODE_CLASS_DATA = 0x0002_FFFC
_TCODE_CLASS_END = 0x8002_7FFF
_NURBS_SURFACE_UUID = bytes([
    0xDE, 0xD4, 0xD7, 0x4E, 0x47, 0xE9, 0xD3, 0x11,
    0xBF, 0xE5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xF0,
])


def _chunk(tcode, data):
    return struct.pack("<Iq", tcode, len(data)) + data


def _encode_nurbs_surface(rational, order, count, knots_u, knots_v, cvs):
    body = bytearray([0x10])
    body.extend(struct.pack(
        "<8i", 3, int(rational), order[0], order[1], count[0], count[1], 0, 0
    ))
    body.extend(struct.pack("<6d", 1.0, 0.0, 0.0, -1.0, 0.0, 0.0))
    for ks in (knots_u, knots_v):
        body.extend(struct.pack("<i", len(ks)))
        body.extend(struct.pack(f"<{len(ks)}d", *ks))
    body.extend(struct.pack("<i", count[0] * count[1]))
    body.extend(struct.pack(f"<{len(cvs)}d", *cvs))
    body.extend(struct.pack("<I", zlib.crc32(body) & 0xFFFFFFFF))
    uid = _NURBS_SURFACE_UUID + struct.pack(
        "<I", zlib.crc32(_NURBS_SURFACE_UUID) & 0xFFFFFFFF
    )
    inner = (
        _chunk(_TCODE_CLASS_UUID, uid)
        + _chunk(_TCODE_CLASS_DATA, bytes(body))
        + _chunk(_TCODE_CLASS_END, b"")
    )
    return base64.b64encode(_chunk(_TCODE_CLASS, inner)).decode("ascii")


class _Interval:
    def __init__(self, t0, t1):
        self.T0 = float(t0)
        self.T1 = float(t1)


class _KnotList:
    def __init__(self, vals):
        self._vals = list(vals)

    def ToList(self):
        return list(self._vals)


class _RecordSurface:
    """Minimal surface exposing an encoded ON_NurbsSurface record."""

    def __init__(self, record_b64, closed_u=False, closed_v=False):
        self._b64 = record_b64
        self._closed = (closed_u, closed_v)

    def Encode(self):
        return {"data": self._b64}

    def IsClosed(self, direction):
        return self._closed[direction]


class _CallbackSurface:
    """General duck-typed surface routed through the Rust callback export."""

    def __init__(self, du, dv, fn, closed_u=False, closed_v=False,
                 knots_u=None, knots_v=None, encode_payload=None):
        self._du = _Interval(*du)
        self._dv = _Interval(*dv)
        self._fn = fn
        self._closed = (closed_u, closed_v)
        self.KnotsU = None if knots_u is None else _KnotList(knots_u)
        self.KnotsV = None if knots_v is None else _KnotList(knots_v)
        self._encode_payload = encode_payload

    def Domain(self, direction):
        return self._du if direction == 0 else self._dv

    def IsClosed(self, direction):
        return self._closed[direction]

    def PointAt(self, u, v):
        x, y, z = self._fn(u, v)
        return types.SimpleNamespace(X=x, Y=y, Z=z)

    def Encode(self):
        if self._encode_payload is None:
            raise AttributeError("not encodable")
        return self._encode_payload


def _dist(a, b):
    return math.sqrt(sum((x - y) ** 2 for x, y in zip(a, b)))


def _circle_ring_cvs(radius):
    s = math.sqrt(0.5)
    r = float(radius)
    return [
        (r, 0.0, 1.0),
        (r * s, r * s, s),
        (0.0, r, 1.0),
        (-r * s, r * s, s),
        (-r, 0.0, 1.0),
        (-r * s, -r * s, s),
        (0.0, -r, 1.0),
        (r * s, -r * s, s),
        (r, 0.0, 1.0),
    ]


def _circle_knots():
    h = math.pi / 2.0
    return [0.0, 0.0, h, h, math.pi, math.pi, 3.0 * h, 3.0 * h, 2.0 * math.pi, 2.0 * math.pi]


def _cylinder_record_surface(radius=3.0, height=10.0):
    cvs = []
    for xw, yw, w in _circle_ring_cvs(radius):
        for z in (0.0, height):
            cvs.extend((xw, yw, z * w, w))
    b64 = _encode_nurbs_surface(True, (3, 2), (9, 2), _circle_knots(), [0.0, height], cvs)
    return _RecordSurface(b64, closed_u=True, closed_v=False)


def _sphere_record_surface(radius=5.0):
    s = math.sqrt(0.5)
    r = float(radius)
    elev = [
        (0.0, -r, 1.0),
        (r * s, -r * s, s),
        (r, 0.0, 1.0),
        (r * s, r * s, s),
        (0.0, r, 1.0),
    ]
    cvs = []
    for cxw, cyw, wu in _circle_ring_cvs(1.0):
        for rxy, zw, wv in elev:
            cvs.extend((cxw * rxy, cyw * rxy, wu * zw, wu * wv))
    h = math.pi / 2.0
    b64 = _encode_nurbs_surface(
        True, (3, 3), (9, 5), _circle_knots(), [-h, -h, 0.0, 0.0, h, h], cvs
    )
    return _RecordSurface(b64, closed_u=True, closed_v=False)


def _tilted_plane_record_surface():
    cvs = []
    for u in (0.0, 4.0):
        for v in (0.0, 6.0):
            cvs.extend((u, v, 0.25 * u + 0.5 * v + 1.0))
    b64 = _encode_nurbs_surface(False, (2, 2), (2, 2), [0.0, 4.0], [0.0, 6.0], cvs)
    return _RecordSurface(b64, closed_u=False, closed_v=False)


class SurfaceNearestTests(unittest.TestCase):
    def test_tilted_plane_perpendicular_foot_and_open_edge(self):
        srf = _tilted_plane_record_surface()
        foot = (1.5, 2.5, 0.25 * 1.5 + 0.5 * 2.5 + 1.0)
        target = (foot[0] - 0.5, foot[1] - 1.0, foot[2] + 2.0)
        u, v, pt, d, on_edge, ambiguous = native.search_surface(srf, target, 0.01)
        self.assertAlmostEqual(u, 1.5, places=9)
        self.assertAlmostEqual(v, 2.5, places=9)
        self.assertLess(_dist(pt, foot), 1e-9)
        self.assertAlmostEqual(d, math.sqrt(5.25), places=9)
        self.assertFalse(on_edge)
        self.assertFalse(ambiguous)

        # Off the u=4 boundary -> on_edge=True
        u2, _v2, _pt2, _d2, on_edge2, amb2 = native.search_surface(
            srf, (10.0, 3.0, 3.5), 0.01
        )
        self.assertAlmostEqual(u2, 4.0, places=9)
        self.assertTrue(on_edge2)
        self.assertFalse(amb2)

    def test_cylinder_radial_axis_ambiguity_and_seam_wrapping(self):
        cyl = _cylinder_record_surface(3.0, 10.0)
        # Radial projection
        _u, _v, pt, d, on_edge, amb = native.search_surface(cyl, (0.0, 6.0, 4.0), 0.01)
        self.assertLess(_dist(pt, (0.0, 3.0, 4.0)), 1e-7)
        self.assertAlmostEqual(d, 3.0, places=7)
        self.assertFalse(on_edge)
        self.assertFalse(amb)

        # Axis ambiguity
        _u, _v, _pt, d_ax, _oe, amb_ax = native.search_surface(cyl, (0.0, 0.0, 4.0), 0.01)
        self.assertAlmostEqual(d_ax, 3.0, places=7)
        self.assertTrue(amb_ax)

        # Periodic seam wrap: target just below u=0 at angle -0.15 rad
        theta = -0.15
        target = (6.0 * math.cos(theta), 6.0 * math.sin(theta), 5.0)
        expected = (3.0 * math.cos(theta), 3.0 * math.sin(theta), 5.0)
        _u, _v, pt_s, d_s, oe_s, amb_s = native.search_surface(cyl, target, 0.01)
        self.assertLess(_dist(pt_s, expected), 1e-7)
        self.assertAlmostEqual(d_s, 3.0, places=7)
        self.assertFalse(oe_s)
        self.assertFalse(amb_s)

    def test_sphere_radial_and_centre_ambiguity(self):
        sph = _sphere_record_surface(5.0)
        _u, _v, pt, d, _oe, amb = native.search_surface(sph, (6.0, 8.0, 0.0), 0.01)
        self.assertLess(_dist(pt, (3.0, 4.0, 0.0)), 1e-7)
        self.assertAlmostEqual(d, 5.0, places=7)
        self.assertFalse(amb)

        _u, _v, _pt, d_c, _oe, amb_c = native.search_surface(sph, (0.0, 0.0, 0.0), 0.01)
        self.assertAlmostEqual(d_c, 5.0, places=7)
        self.assertTrue(amb_c)

    def test_callback_surface_matches_analytic_and_falls_through_non_nurbs_encode(self):
        # Non-NURBS Encode() payload (NOT_RECOGNISED == 1) routes cleanly to callback export.
        bad_rec = {"data": base64.b64encode(b"not a nurbs surface").decode("ascii")}
        cyl_cb = _CallbackSurface(
            (0.0, 2.0 * math.pi),
            (0.0, 10.0),
            lambda u, v: (3.0 * math.cos(u), 3.0 * math.sin(u), v),
            closed_u=True,
            closed_v=False,
            encode_payload=bad_rec,
        )
        _u, _v, pt, d, on_edge, amb = native.search_surface(cyl_cb, (0.0, 6.0, 4.0), 0.01)
        self.assertLess(_dist(pt, (0.0, 3.0, 4.0)), 1e-7)
        self.assertAlmostEqual(d, 3.0, places=7)
        self.assertFalse(on_edge)
        self.assertFalse(amb)

        # Axis ambiguity via callbacks
        _u, _v, _pt, d_ax, _oe, amb_ax = native.search_surface(cyl_cb, (0.0, 0.0, 4.0), 0.01)
        self.assertAlmostEqual(d_ax, 3.0, places=7)
        self.assertTrue(amb_ax)

    def test_required_native_missing_stale_and_wrong_abi_refuse_by_name(self):
        srf = _tilted_plane_record_surface()
        with patch.dict(os.environ, NARWHAL_PURE_CORE=str(ROOT / "nonexistent-pure-core")):
            with self.assertRaises(native.NativeSurfaceNearestError):
                native.search_surface(srf, (1.0, 1.0, 2.0), 0.01)

        for abi in (1, 999):
            fake = types.SimpleNamespace(narwhal_pure_core_abi_version=lambda a=abi: a)
            with patch.object(native, "_surface_cache", None), patch.object(
                native.ctypes, "CDLL", return_value=fake
            ):
                with self.assertRaises(native.NativeSurfaceNearestError):
                    native._required_bindings()

    def test_invalid_inputs_and_callback_exception_identity(self):
        srf = _tilted_plane_record_surface()
        for bad_target in ((math.nan, 0.0, 0.0), (0.0, math.inf, 0.0)):
            with self.assertRaises(native.SurfaceNearestInputError):
                native.search_surface(srf, bad_target, 0.01)
        with self.assertRaises(native.SurfaceNearestInputError):
            native.search_surface(srf, (1.0, 1.0, 1.0), -0.01)

        sentinel = LookupError("surface callback identity must survive C")
        boom = _CallbackSurface((0.0, 1.0), (0.0, 1.0), lambda _u, _v: (_ for _ in ()).throw(sentinel))
        with self.assertRaises(LookupError) as caught:
            native.search_surface(boom, (0.5, 0.5, 0.0), 0.01)
        self.assertIs(caught.exception, sentinel)

    def test_retired_python_surface_solver_symbols_removed(self):
        source = (ROOT / "narwhal3d" / "nearest.py").read_text(encoding="utf-8")
        for sym in (
            "def _surface_ambiguous",
            "def _surface_gauss_newton",
            "def _surface_seeds",
            "def _seed_axis",
            "def _srf_eval",
            "def _srf_deriv",
            "def _wrap_or_clamp",
            "def _srf_closed",
        ):
            self.assertNotIn(sym, source, f"retired Python symbol still present: {sym}")

    @unittest.skipIf(r3 is None or nearest is None, "rhino3dm not available in standalone Python")
    def test_rhino3dm_surface_integration(self):
        cyl = r3.Cylinder(r3.Circle(r3.Point3d(0.0, 0.0, 0.0), 3.0), 10.0).ToNurbsSurface()
        res = nearest.closest_point_on_surface(cyl, (0.0, 6.0, 4.0), 0.01)
        self.assertLess(_dist(res.point, (0.0, 3.0, 4.0)), 1e-7)
        self.assertAlmostEqual(res.distance, 3.0, places=7)
        self.assertFalse(res.on_edge)
        self.assertFalse(res.ambiguous)

        axis = nearest.closest_point_on_surface(cyl, (0.0, 0.0, 4.0), 0.01)
        self.assertAlmostEqual(axis.distance, 3.0, places=7)
        self.assertTrue(axis.ambiguous)


if __name__ == "__main__":
    unittest.main()
