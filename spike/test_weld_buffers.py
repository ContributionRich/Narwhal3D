#!/usr/bin/env python3
"""Live host-boundary checks for zero-tuple Rust mesh welding (#547 / #530 follow-up)."""
from __future__ import annotations

import array
import math
import os
import struct
import sys
import unittest
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from narwhal3d import bridge, native_pure  # noqa: E402


def _f64_bits(x: float) -> int:
    return struct.unpack("<Q", struct.pack("<d", float(x)))[0]


class WeldZeroTupleBufferTests(unittest.TestCase):
    def test_frozen_530_golden_half_quantum_and_signed_zero_bit_identical(self):
        # Frozen fixture from #530 (native/pure_core/src/weld.rs):
        verts = [
            (0.0, 0.0, 0.0),
            (0.5e-7, -0.5e-7, 0.0),
            (2.0e-7, -2.0e-7, 0.0),
            (1.5e-7, -1.5e-7, 0.0),
            (2.5e-7, -2.5e-7, 0.0),
            (3.5e-7, -3.5e-7, 0.0),
            (4.0e-7, -4.0e-7, 0.0),
        ]
        tris = [(0, 1, 2), (0, 2, 5), (3, 4, 6)]
        edges = [(1, 2), (0, 1), (5, 2), (2, 5), (6, 4)]

        v_mv, t_mv, e_mv = native_pure.weld_mesh_buffers(
            verts, tris, bridge.PROXY_WELD_TOL, edges=edges
        )
        self.assertIsInstance(v_mv, memoryview)
        self.assertIsInstance(t_mv, memoryview)
        self.assertIsInstance(e_mv, memoryview)

        expected_v = [0.0, 0.0, 0.0, 2.0e-7, -2.0e-7, 0.0, 3.5e-7, -3.5e-7, 0.0]
        self.assertEqual([_f64_bits(x) for x in v_mv], [_f64_bits(x) for x in expected_v])
        self.assertEqual(t_mv.tolist(), [0, 1, 2])
        self.assertEqual(e_mv.tolist(), [0, 1, 1, 2])

        # Signed-zero & extreme finite values from #530:
        sz_verts = [(-0.2e-7, 0.0, 0.0), (0.2e-7, -0.0, 0.0), (1.0e40, 0.0, 0.0), (2.0e40, 0.0, 0.0)]
        sz_tris = [(0, 2, 3), (0, 1, 2)]
        sz_v, sz_t = native_pure.weld_mesh_buffers(sz_verts, sz_tris, bridge.PROXY_WELD_TOL)
        self.assertEqual(_f64_bits(sz_v[0]), _f64_bits(-0.2e-7))
        self.assertEqual(_f64_bits(sz_v[3]), _f64_bits(1.0e40))
        self.assertEqual(_f64_bits(sz_v[6]), _f64_bits(2.0e40))
        self.assertEqual(sz_t.tolist(), [0, 1, 2])

    def test_bridge_returns_ndarray_views_and_zero_copy_consumes_them(self):
        # 80-face scale fixture from #530 (23,120 verts, 40,960 tris) + boundary edges
        verts = []
        tris = []
        edges = []
        for fy in range(8):
            for fx in range(10):
                base = len(verts)
                jitter = (((fx * 7 + fy * 13) % 5) - 2) * 1e-8
                for iy in range(17):
                    for ix in range(17):
                        x = float(fx * 16 + ix) + (jitter if ix in (0, 16) else 0.0)
                        y = float(fy * 16 + iy) + (jitter if iy in (0, 16) else 0.0)
                        z = math.sin(x * 0.1) * math.cos(y * 0.1)
                        verts.append((x, y, z))
                for iy in range(16):
                    for ix in range(16):
                        v0 = base + iy * 17 + ix
                        v1 = v0 + 1
                        v2 = v0 + 17
                        v3 = v2 + 1
                        tris.extend(((v0, v1, v3), (v0, v3, v2)))
                for k in range(16):
                    edges.extend(((base + k, base + k + 1), (base + k * 17, base + (k + 1) * 17)))

        ov, ot, oe = bridge._weld_tessellation_edges(verts, tris, edges)
        self.assertIsInstance(ov, np.ndarray)
        self.assertIsInstance(ot, np.ndarray)
        self.assertIsInstance(oe, np.ndarray)
        self.assertEqual(ov.shape, (20785, 3))
        self.assertEqual(ot.shape, (40960, 3))
        self.assertEqual(ov.dtype, np.float64)
        self.assertEqual(ot.dtype, np.uint32)
        self.assertEqual(oe.dtype, np.uint32)
        self.assertEqual(oe.ndim, 2)
        self.assertEqual(oe.shape[1], 2)

        # Bit-identical to backward-compatible _weld_with_remap + Python edge remap:
        wv, wt, remap = bridge._weld_with_remap(verts, tris)
        self.assertIsInstance(wv, list)
        self.assertIsInstance(wv[0], tuple)
        self.assertEqual(ov.tobytes(), np.asarray(wv, dtype=np.float64).tobytes())
        self.assertEqual(ot.tobytes(), np.asarray(wt, dtype=np.uint32).tobytes())
        want_edges = sorted({(min(remap[a], remap[b]), max(remap[a], remap[b]))
                             for a, b in edges if remap[a] != remap[b]})
        self.assertEqual(oe.tobytes(), np.asarray(want_edges, dtype=np.uint32).reshape(-1, 2).tobytes())

        # Flat/2D buffer inputs (including non-native endianness) must give the exact same result:
        ov2, ot2, oe2 = bridge._weld_tessellation_edges(
            np.asarray(verts, dtype=np.float64),
            np.asarray(tris, dtype=np.uint32),
            np.asarray(edges, dtype=np.uint32),
        )
        self.assertEqual(ov2.tobytes(), ov.tobytes())
        self.assertEqual(ot2.tobytes(), ot.tobytes())
        self.assertEqual(oe2.tobytes(), oe.tobytes())
        ov_be, ot_be, oe_be = bridge._weld_tessellation_edges(
            np.asarray(verts[:10], dtype=">f8"),
            np.asarray([(0, 1, 2)], dtype=">u4"),
            np.asarray([(0, 1)], dtype=">u4"),
        )
        self.assertEqual(ov_be.shape, (10, 3))
        self.assertEqual(ot_be.tolist(), [[0, 1, 2]])
        self.assertEqual(oe_be.tolist(), [[0, 1]])

        # Zero-copy into DisplayMeshSpec & _flat:
        bm = bridge.DisplayMeshSpec()
        bm.set_triangles(ov, ot)
        self.assertTrue(np.shares_memory(bm.positions(), ov))
        self.assertTrue(np.shares_memory(bm._arrays[1], ot))
        self.assertEqual(len(bridge._flat(ov)), ov.size)
        self.assertEqual(len(bridge._flat(oe, "q")), oe.size)

    def test_empty_and_refusal_contracts(self):
        v, t, e = bridge._weld_tessellation_edges([], [], [])
        self.assertEqual(v.shape, (0, 3))
        self.assertEqual(t.shape, (0, 3))
        self.assertEqual(e.shape, (0, 2))
        self.assertEqual(len(bridge._flat(v)), 0)
        self.assertEqual(len(bridge._flat(e, "q")), 0)

        # Compacted backing buffers must match surviving counts, not input capacity.
        dup_v = [(0.0, 0.0, 0.0), (1e-9, 0.0, 0.0), (1.0, 0.0, 0.0), (0.0, 1.0, 0.0)]
        dup_t = [(0, 1, 2), (0, 2, 3)]
        dup_e = [(0, 1), (1, 2), (0, 2)]
        mv_v, mv_t, mv_e = native_pure.weld_mesh_buffers(dup_v, dup_t, 1e-7, edges=dup_e)
        self.assertEqual(len(mv_v.obj), 3 * 3)
        self.assertEqual(len(mv_t.obj), 1 * 3)
        self.assertEqual(len(mv_e.obj), 1 * 2)

        with self.assertRaises(ValueError):
            native_pure.weld_mesh_buffers([(float("nan"), 0.0, 0.0)], [], 1e-7)
        with self.assertRaises(ValueError):
            native_pure.weld_mesh_buffers([(0.0, 0.0, 0.0)], [(0, 0, 5)], 1e-7)
        with self.assertRaises(ValueError):
            native_pure.weld_mesh_buffers([(0.0, 0.0, 0.0)], [], 1e-7, edges=[(0, 2)])
        with self.assertRaises(ValueError):
            native_pure.weld_mesh_buffers([(0.0, 0.0)], [], 1e-7)
        with self.assertRaises(ValueError):
            native_pure.weld_mesh_buffers([(0.0, 0.0), (0.0, 1.0, 0.0, 0.0)], [], 1e-7)

        old = os.environ.get("NARWHAL_PURE_CORE")
        try:
            os.environ["NARWHAL_PURE_CORE"] = ""
            native_pure._reset_for_tests()
            with self.assertRaises(RuntimeError):
                bridge._weld_tessellation([(0.0, 0.0, 0.0)], [])
        finally:
            if old is None:
                os.environ.pop("NARWHAL_PURE_CORE", None)
            else:
                os.environ["NARWHAL_PURE_CORE"] = old
            native_pure._reset_for_tests()


if __name__ == "__main__":
    unittest.main()
